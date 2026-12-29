//! Que programas estão com o som aberto agora: quem toca, quem grava, em que dispositivo, o
//! volume e se está mudo. O Windows separa o som por programa; daqui leem a lista de
//! processos, os Detalhes e a página Informações adicionais.

use std::collections::HashMap;
use std::time::Duration;

use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eCapture, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::core::Interface;

use crate::facts::{Entry, joined, line, under};
use crate::kept::Kept;

/// O som de um programa num dispositivo.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Session {
    /// 0 = os sons do próprio Windows.
    pub pid: u32,
    pub device: String,
    pub capture: bool,
    /// Aberto e em andamento, mesmo que em silêncio.
    pub active: bool,
    /// O pico medido agora, de 0 a 1; `None` = o dispositivo não mede.
    pub peak: Option<f32>,
    pub volume: Option<f32>,
    pub muted: bool,
}

static SESSIONS: Kept<Option<Vec<Session>>> = Kept::new(Duration::from_secs(3), || {
    // SAFETY: a thread sai do COM como entrou.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let found = read();
    if com {
        unsafe { CoUninitialize() };
    }
    found
});

/// `None` = o serviço de som não respondeu.
fn read() -> Option<Vec<Session>> {
    let mut out: Vec<(Session, Option<IAudioMeterInformation>)> = Vec::new();
    // SAFETY: interfaces do COM usadas só nesta thread, que o iniciou.
    unsafe {
        let list = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        for flow in [eRender, eCapture] {
            let Ok(devices) = list.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { continue };
            for index in 0..devices.GetCount().unwrap_or(0) {
                let Ok(device) = devices.Item(index) else { continue };
                let name = crate::information::device_name(&device);
                let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
                for index in 0..sessions.GetCount().unwrap_or(0) {
                    let Some(control) = sessions.GetSession(index).ok().and_then(|session| session.cast::<IAudioSessionControl2>().ok()) else { continue };
                    let pid = if control.IsSystemSoundsSession() == S_OK { 0 } else { control.GetProcessId().unwrap_or(0) };
                    let volume = control.cast::<ISimpleAudioVolume>().ok();
                    let session = Session {
                        pid,
                        device: name.clone(),
                        capture: flow == eCapture,
                        active: control.GetState().is_ok_and(|state| state == AudioSessionStateActive),
                        peak: None,
                        volume: volume.as_ref().and_then(|volume| volume.GetMasterVolume().ok()),
                        muted: volume.is_some_and(|volume| volume.GetMute().is_ok_and(|muted| muted.as_bool())),
                    };
                    let meter = if session.active { control.cast::<IAudioMeterInformation>().ok() } else { None };
                    out.push((session, meter));
                }
            }
        }
        // Uma fala tem pausas: um instante só diria "em silêncio" a toda hora.
        for round in 0..6 {
            for (session, meter) in &mut out {
                if let Some(peak) = meter.as_ref().and_then(|meter| meter.GetPeakValue().ok()) {
                    session.peak = Some(session.peak.unwrap_or(0.0).max(peak));
                }
            }
            if round < 5 && out.iter().any(|(_, meter)| meter.is_some()) {
                std::thread::sleep(Duration::from_millis(60));
            }
        }
    }
    Some(out.into_iter().map(|(session, _)| session).collect())
}

/// Menos que isto (uns −80 dB) é o ruído de quem abriu o som e não toca nada.
const SILENCE: f32 = 0.0001;

impl Session {
    /// Está saindo (ou entrando) som agora?
    pub fn heard(&self) -> bool {
        self.active && self.peak.is_none_or(|peak| peak > SILENCE)
    }

    fn state(&self) -> &'static str {
        match (self.capture, self.heard()) {
            _ if !self.active => "aberto, parado",
            (true, _) => "gravando",
            (false, true) => "tocando",
            (false, false) => "em silêncio",
        }
    }

    fn text(&self) -> String {
        // Do que se grava, o Windows guarda o volume, mas quase nenhum programa o usa.
        let volume = if self.capture { None } else { self.volume }.map_or(String::new(), |volume| format!("volume em {}%", (volume * 100.0).round() as u32));
        joined([self.state().to_string(), volume, if self.muted { "sem som".to_string() } else { String::new() }])
    }

    /// O que merece aparecer primeiro.
    fn order(&self) -> (bool, bool, bool) {
        (!self.heard(), !self.active, self.capture)
    }
}

/// O som de um processo ("" = nenhum); `None` enquanto não chega.
pub fn text(pid: u32) -> Option<String> {
    Some(words(SESSIONS.get()?.as_ref().as_deref().unwrap_or_default(), pid))
}

fn words(list: &[Session], pid: u32) -> String {
    let mut own: Vec<&Session> = list.iter().filter(|session| session.pid == pid && session.active).collect();
    own.sort_by_key(|session| session.order());
    let mut texts: Vec<String> = own.iter().map(|session| session.text()).collect();
    texts.dedup();
    texts.join("; ")
}

pub fn playing(pid: u32) -> bool {
    SESSIONS.get().is_some_and(|found| found.as_ref().as_deref().unwrap_or_default().iter().any(|session| session.pid == pid && !session.capture && !session.muted && session.heard()))
}

/// Os processos que estão tocando algo agora; nenhum, enquanto não se sabe.
pub fn sounding() -> Vec<u32> {
    let found = SESSIONS.get();
    let list = found.as_deref().and_then(Option::as_deref).unwrap_or_default();
    list.iter().filter(|session| !session.capture && !session.muted && session.heard()).map(|session| session.pid).collect()
}

/// As linhas da página Informações adicionais.
pub fn lines() -> Vec<Entry> {
    use crate::information::SESSIONS as PLACE;
    let found = SESSIONS.wait();
    let Some(list) = found.as_ref() else { return under(PLACE, [line("Programas usando o som", "Não informado", "")]) };
    let mut list: Vec<&Session> = list.iter().filter(|session| session.active || session.pid != 0).collect();
    if list.is_empty() {
        return under(PLACE, [line("Programas usando o som", "Nenhum", "")]);
    }
    list.sort_by_key(|session| session.order());
    let mut paths: HashMap<u32, String> = HashMap::new();
    under(
        PLACE,
        list.into_iter().map(|session| {
            let path = paths.entry(session.pid).or_insert_with(|| if session.pid == 0 { String::new() } else { crate::process::image(session.pid).0.unwrap_or_default() }).clone();
            let name = match session.pid {
                0 => "Sons do Windows".to_string(),
                pid => format!("{} ({pid})", path.rsplit('\\').next().unwrap_or("")),
            };
            line(name, session.text(), session.device.clone()).at(path)
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn som_de_um_processo() {
        let session = |capture, active, peak, volume, muted| Session { pid: 7, device: "Fones".into(), capture, active, peak, volume: Some(volume), muted };
        let list = [session(false, false, None, 1.0, false), session(true, true, Some(0.0), 1.0, false), session(false, true, Some(0.4), 0.805, false), session(false, true, Some(0.0), 0.5, true)];
        assert_eq!(words(&list, 7), "tocando · volume em 81%; em silêncio · volume em 50% · sem som; gravando");
        assert_eq!(words(&list, 8), "");
        assert_eq!(words(&list[..1], 7), "");
        assert_eq!(list[0].text(), "aberto, parado · volume em 100%");
        // Sem medidor, quem está em andamento conta como tocando.
        assert!(session(false, true, None, 1.0, false).heard());
    }

    #[test]
    fn sons_deste_computador() {
        for (_, l) in lines() {
            println!("{} = {} ({})", l.item, l.value, l.detail);
        }
    }
}
