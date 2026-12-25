//! O que se mede do outro lado do USB: bombas e blocos de água, controladoras de ventoinhas,
//! fontes de alimentação e a bateria do que usa um receptor sem fio próprio.
//!
//! Uns mandam as medidas sozinhos, e basta escutar. Outros só respondem se perguntados, o que é
//! escrever neles: só com a opção ligada, que avisa. Só se abre aparelho conhecido, e nenhuma
//! velocidade, luz ou ajuste é mudado. `models` sabe o formato de cada um; `wireless`, o dos
//! receptores. Tudo roda numa thread própria, porque um aparelho pode demorar a responder.

mod models;
mod wireless;

use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidD_FreePreparsedData, HidD_GetFeature, HidD_GetHidGuid, HidD_GetPreparsedData, HidP_GetCaps, HidP_GetValueCaps, HidP_Output, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{ERROR_IO_PENDING, HWND, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, ReadFile, WriteFile};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW};

use super::*;

/// Perguntar aos que não falam sozinhos: só se a pessoa ligar.
pub const ASK_KEY: &str = "sensors.usb";
static ASK: AtomicBool = AtomicBool::new(false);
static FOUND: Mutex<Vec<Device>> = Mutex::new(Vec::new());
static THREAD: OnceLock<std::thread::Thread> = OnceLock::new();

const RISK: &str = "Alguns aparelhos USB só dizem o que medem se alguém perguntar: bombas e blocos de água, controladoras de ventoinhas, fontes de alimentação e a bateria de mouses e teclados sem fio. Perguntar é escrever no aparelho, como faz o programa do fabricante; a alguns se pede que passem a informar uma vez por segundo.";
const CARE: &str = "Nenhuma velocidade, luz ou outro ajuste é mudado. Mesmo assim, com o programa do fabricante aberto os dois podem pegar a resposta um do outro e mostrar um número trocado: use um de cada vez. Se um aparelho passar a se comportar mal, desmarque esta opção e reconecte-o.";
const SILENT: &str = "este aparelho só responde se perguntado: ligue nas Opções, aba Sensores";

pub fn asks() -> bool {
    ASK.load(Ordering::Relaxed)
}

pub fn set_asks(on: bool) {
    if ASK.swap(on, Ordering::Relaxed) != on && let Some(thread) = THREAD.get() {
        thread.unpark();
    }
}

/// Diz o que pode acontecer e pergunta.
pub fn accept(owner: HWND) -> bool {
    let text = crate::lang::localized(&format!("{RISK}\n\n{CARE}\n\nPerguntar mesmo assim?"));
    unsafe { MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), PCWSTR(crate::lang::localized("Aparelhos USB").as_ptr()), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

/// Com quem se fala. Nos testes, um aparelho de mentira.
trait Talk {
    /// O próximo recado que chegar em até `ms` milissegundos. O primeiro byte é o número do
    /// recado, quando o aparelho os numera.
    fn next(&mut self, ms: u32) -> Option<Vec<u8>>;
    fn send(&mut self, message: &[u8]) -> bool;
    /// Um recado que fica guardado no aparelho.
    fn feature(&mut self, number: u8, room: usize) -> Option<Vec<u8>>;

    /// Joga fora o que já estava na fila.
    fn flush(&mut self) {
        for _ in 0..256 {
            if self.next(0).is_none() {
                break;
            }
        }
    }

    /// Pergunta e espera a resposta que serve, deixando passar as outras.
    fn ask<T>(&mut self, message: &[u8], ms: u32, serves: impl Fn(&[u8]) -> Option<T>) -> Option<T>
    where
        Self: Sized,
    {
        self.flush();
        self.send(message).then_some(())?;
        let start = Instant::now();
        while let Some(left) = Duration::from_millis(ms as u64).checked_sub(start.elapsed()) {
            if let Some(found) = serves(&self.next(left.as_millis() as u32)?) {
                return Some(found);
            }
        }
        None
    }
}

/// Um aparelho aberto. Há sempre uma leitura pendurada: o que chega entre uma volta e outra o
/// Windows guarda.
struct Pipe {
    handle: Handle,
    arrived: Handle,
    /// Na memória até a leitura acabar: é o Windows quem escreve nestes dois.
    state: Box<OVERLAPPED>,
    buffer: Vec<u8>,
    waiting: bool,
    caps: HIDP_CAPS,
    /// Os recados que ele recebe têm número?
    numbered: bool,
}

fn event() -> Option<Handle> {
    unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok().map(Handle)
}

/// A descrição que o aparelho dá de si, e se numera o que recebe.
fn describe(handle: &Handle) -> Option<(HIDP_CAPS, bool)> {
    unsafe {
        let mut shape = PHIDP_PREPARSED_DATA::default();
        if HidD_GetPreparsedData(handle.raw(), &mut shape) == 0 {
            return None;
        }
        let mut caps = HIDP_CAPS::default();
        let good = HidP_GetCaps(shape, &mut caps) == HIDP_STATUS_SUCCESS;
        let mut count = caps.NumberOutputValueCaps;
        let mut values = vec![HIDP_VALUE_CAPS::default(); count as usize];
        let numbered = count > 0 && HidP_GetValueCaps(HidP_Output, values.as_mut_ptr(), &mut count, shape) == HIDP_STATUS_SUCCESS && values.iter().take(count as usize).any(|value| value.ReportID != 0);
        let _ = HidD_FreePreparsedData(shape);
        good.then_some((caps, numbered))
    }
}

impl Pipe {
    fn open(path: &str, write: bool) -> Option<Self> {
        let path = wide(path);
        let access = GENERIC_READ.0 | if write { GENERIC_WRITE.0 } else { 0 };
        let handle = unsafe { CreateFileW(PCWSTR(path.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None) }.ok().map(Handle)?;
        let (caps, numbered) = describe(&handle)?;
        Some(Self { handle, arrived: event()?, state: Box::default(), buffer: vec![0; caps.InputReportByteLength as usize], waiting: false, caps, numbered })
    }

    /// Pendura uma leitura. `false` se o aparelho se foi.
    fn listen(&mut self) -> bool {
        if self.waiting || self.buffer.is_empty() {
            return self.waiting;
        }
        *self.state = OVERLAPPED { hEvent: self.arrived.raw(), ..Default::default() };
        unsafe {
            let _ = ResetEvent(self.arrived.raw());
            // SAFETY: `buffer` e `state` ficam onde estão até `waiting` voltar a falso.
            let started = ReadFile(self.handle.raw(), Some(&mut self.buffer), None, Some(&mut *self.state));
            self.waiting = started.is_ok() || started.is_err_and(|error| error.code() == ERROR_IO_PENDING.to_hresult());
        }
        self.waiting
    }
}

impl Talk for Pipe {
    fn next(&mut self, ms: u32) -> Option<Vec<u8>> {
        if !self.listen() || unsafe { WaitForSingleObject(self.arrived.raw(), ms) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut size = 0;
        let done = unsafe { GetOverlappedResult(self.handle.raw(), &*self.state, &mut size, false) }.is_ok();
        self.waiting = false;
        let data = done.then(|| self.buffer[..(size as usize).min(self.buffer.len())].to_vec()).filter(|data| !data.is_empty())?;
        self.listen();
        // Zero no número quer dizer que ele não numera.
        Some(if data[0] == 0 { data[1..].to_vec() } else { data })
    }

    fn send(&mut self, message: &[u8]) -> bool {
        let mut data = if self.numbered { Vec::new() } else { vec![0] };
        data.extend_from_slice(message);
        let room = self.caps.OutputReportByteLength as usize;
        if data.len() > room {
            return false;
        }
        data.resize(room, 0);
        let Some(done) = event() else { return false };
        let mut state = OVERLAPPED { hEvent: done.raw(), ..Default::default() };
        unsafe {
            let started = WriteFile(self.handle.raw(), Some(&data), None, Some(&mut state));
            if started.is_err_and(|error| error.code() != ERROR_IO_PENDING.to_hresult()) {
                return false;
            }
            let mut size = 0;
            if WaitForSingleObject(done.raw(), 500) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(self.handle.raw(), Some(&state));
            }
            // Espera o fim, com ou sem sucesso: `data` e `state` acabam aqui.
            GetOverlappedResult(self.handle.raw(), &state, &mut size, true).is_ok()
        }
    }

    fn feature(&mut self, number: u8, room: usize) -> Option<Vec<u8>> {
        let mut data = vec![0u8; self.caps.FeatureReportByteLength as usize];
        if data.len() < room {
            return None;
        }
        data[0] = number;
        (unsafe { HidD_GetFeature(self.handle.raw(), data.as_mut_ptr().cast(), data.len() as u32) } != 0).then_some(data)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        if self.waiting {
            let mut size = 0;
            unsafe {
                let _ = CancelIoEx(self.handle.raw(), Some(&*self.state));
                let _ = GetOverlappedResult(self.handle.raw(), &*self.state, &mut size, true);
            }
        }
    }
}

/// Os cadeados que os programas combinam usar para não falar ao mesmo tempo com o mesmo aparelho.
fn guarded<T>(name: &str, work: impl FnOnce() -> T) -> Option<T> {
    crate::kernel::shared(name)?.with(work)
}

/// Um aparelho conhecido e presente.
struct Gear {
    path: String,
    model: &'static models::Model,
    /// Só fica aberto enquanto se fala com ele ou se escuta.
    pipe: Option<Pipe>,
    memory: models::Memory,
    tried: Option<Instant>,
}

impl Gear {
    fn device(&mut self, asks: bool) -> Option<Device> {
        if self.model.asks() && !asks {
            self.pipe = None;
            return Some(self.shown(vec![words("Leitura", Kind::Health, NOT_REPORTED, SILENT)]));
        }
        if self.pipe.is_none() && due(self.tried, ENUMERATE_EVERY / 4) {
            self.tried = Some(Instant::now());
            self.pipe = Pipe::open(&self.path, asks);
        }
        let pipe = self.pipe.as_mut()?;
        let (model, memory) = (self.model, &mut self.memory);
        let mut read = || model.read(pipe, memory, asks);
        let found = match model.guard() {
            Some(name) => guarded(name, read).flatten(),
            None => read(),
        };
        let readings = match found {
            Some(readings) => readings,
            // Aberto só para escutar antes de a opção ligar: abre de novo para poder perguntar.
            None if self.memory.stale() => {
                self.pipe = None;
                vec![words("Leitura", Kind::Health, NOT_REPORTED, if model.wakes() && !asks { SILENT } else { "o aparelho não respondeu; feche o programa do fabricante, se estiver aberto" })]
            }
            None => self.memory.last.clone(),
        };
        (!readings.is_empty()).then(|| self.shown(readings))
    }

    fn shown(&self, readings: Vec<Reading>) -> Device {
        Device::plain(format!("usb|{}", instance_id(&self.path).to_lowercase()), self.model.name, self.model.name, Class::Cooling, readings)
    }
}

#[derive(Default)]
struct Hub {
    looked: Option<Instant>,
    gears: Vec<Gear>,
    receivers: wireless::Receivers,
}

/// Os caminhos de todos os aparelhos USB deste tipo, com o fabricante e o produto.
fn paths() -> Vec<(String, (u16, u16))> {
    let class = unsafe { HidD_GetHidGuid() };
    interfaces(&class).into_iter().filter_map(|path| Some((path.clone(), enclosure::usb_ids(&path)?))).collect()
}

impl Hub {
    fn turn(&mut self) {
        let asks = asks();
        if due(self.looked, ENUMERATE_EVERY) {
            self.looked = Some(Instant::now());
            let paths = paths();
            self.gears.retain(|gear| paths.iter().any(|(path, _)| *path == gear.path));
            for (path, ids) in &paths {
                if !self.gears.iter().any(|gear| gear.path == *path)
                    && let Some(model) = models::find(*ids)
                    && let Some((caps, _)) = Handle::open(path, 0).and_then(|handle| describe(&handle))
                    && model.right_part(&caps)
                {
                    self.gears.push(Gear { path: path.clone(), model, pipe: None, memory: Default::default(), tried: None });
                }
            }
            self.receivers.look(paths.into_iter().filter(|(_, (vendor, _))| *vendor == wireless::VENDOR).map(|(path, _)| path).collect());
        }
        let mut found: Vec<Device> = self.gears.iter_mut().filter_map(|gear| gear.device(asks)).collect();
        // Dois iguais: o segundo leva número.
        for i in 1..found.len() {
            let twins = found[..i].iter().filter(|known| known.short == found[i].short).count();
            if twins > 0 {
                found[i].title = format!("{} ({})", found[i].short, twins + 1);
            }
        }
        if asks {
            found.extend(self.receivers.read());
        } else {
            self.receivers.close();
            found.extend(self.receivers.silent());
        }
        *lock(&FOUND) = found;
    }
}

/// Os aparelhos, como a última volta os viu. A thread só nasce se houver algum que se conheça.
pub fn devices(looked: &mut Option<Instant>) -> Vec<Device> {
    if THREAD.get().is_none() && due(*looked, ENUMERATE_EVERY) {
        *looked = Some(Instant::now());
        if paths().iter().any(|(_, ids)| models::find(*ids).is_some() || ids.0 == wireless::VENDOR) {
            THREAD.get_or_init(|| {
                std::thread::spawn(|| {
                    let mut hub = Hub::default();
                    loop {
                        hub.turn();
                        std::thread::park_timeout(if watched() { WATCHED_EVERY } else { IDLE_EVERY });
                    }
                })
                .thread()
                .clone()
            });
        }
    }
    lock(&FOUND).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aparelhos_desta_maquina() {
        for (path, (vendor, product)) in paths() {
            println!("{vendor:04X}:{product:04X} {} {path}", models::find((vendor, product)).map_or("", |model| model.name));
        }
        let mut hub = Hub::default();
        hub.turn();
        for device in lock(&FOUND).iter() {
            println!("{}: {:?}", device.title, device.readings);
        }
    }

    /// Abrir, escutar um instante e fechar com a leitura pendurada, em tudo o que houver.
    #[test]
    fn escutar_e_fechar() {
        for (path, _) in paths() {
            if let Some(mut pipe) = Pipe::open(&path, false) {
                pipe.next(5);
            }
        }
    }
}
