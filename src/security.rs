//! A página Segurança: o antivírus, o firewall e as regras dele, as atualizações, as
//! portas de entrada deste computador e as proteções do próprio Windows. Cada parte se lê
//! numa thread própria (`facts`).

mod access;
mod center;
mod defender;
mod firewall;
mod shield;
mod trust;
mod update;

pub use update::pending as pending_renames;

pub use defender::barred;

use std::time::Duration;

use crate::facts::{HOUR, ONCE, Page, Part, Place};
use crate::metrics::Metrics;
use crate::sections::Data;

pub const CENTER: Place = ("Centro de Segurança", "");
pub const PROTECTION: Place = ("Microsoft Defender", "Proteção");
pub const SCANS: Place = ("Microsoft Defender", "Definições e verificações");
pub const EXCLUSIONS: Place = ("Microsoft Defender", "Fora da verificação");
pub const ATTACK: Place = ("Microsoft Defender", "Redução da superfície de ataque");
pub const BARRED: Place = ("Microsoft Defender", "Programas barrados");
pub const THREATS: Place = ("Microsoft Defender", "Ameaças encontradas");
pub const PROFILES: Place = ("Firewall do Windows", "Perfis");
pub const INBOUND: Place = ("Firewall do Windows", "Regras de entrada");
pub const OUTBOUND: Place = ("Firewall do Windows", "Regras de saída");
pub const UAC: Place = ("Controle de Conta de Usuário", "");
pub const LOGON: Place = ("Entrada no Windows", "");
pub const REMOTE: Place = ("Acesso remoto", "");
pub const UPDATE: Place = ("Windows Update", "Estado");
pub const RESTART: Place = ("Windows Update", "Reinício pendente");
pub const AWAITING: Place = ("Windows Update", "À espera");
pub const INSTALLED: Place = ("Windows Update", "Histórico de instalação");
pub const SYSTEM: Place = ("Sistema", "");
pub const CONTROL: Place = ("Controle de aplicativos", "");
pub const SCRIPTS: Place = ("Scripts", "");
pub const AUDIT: Place = ("Auditoria", "");
pub const ROOTS: Place = ("Certificados raiz acrescentados", "");
pub const CAMERA: Place = ("Privacidade", "Câmera");
pub const MICROPHONE: Place = ("Privacidade", "Microfone");
pub const LOCATION: Place = ("Privacidade", "Localização");

/// Na ordem em que aparecem.
const ORDER: [Place; 25] = [CENTER, PROTECTION, SCANS, EXCLUSIONS, ATTACK, BARRED, THREATS, PROFILES, INBOUND, OUTBOUND, UAC, LOGON, REMOTE, UPDATE, RESTART, AWAITING, INSTALLED, SYSTEM, CONTROL, SCRIPTS, AUDIT, ROOTS, CAMERA, MICROPHONE, LOCATION];

static PAGE: Page = Page::new(
    "security",
    &ORDER,
    &[
        Part { places: &[CENTER], every: Duration::from_secs(60), read: center::products },
        Part { places: &[PROTECTION, SCANS, EXCLUSIONS, ATTACK, THREATS], every: Duration::from_secs(120), read: defender::all },
        Part { places: &[BARRED], every: Duration::from_secs(600), read: defender::barred_lines },
        Part { places: &[PROFILES], every: Duration::from_secs(30), read: firewall::profiles },
        Part { places: &[INBOUND, OUTBOUND], every: ONCE, read: firewall::rules },
        Part { places: &[UAC, LOGON, REMOTE, SCRIPTS], every: Duration::from_secs(60), read: access::all },
        Part { places: &[REMOTE, SCRIPTS], every: ONCE, read: access::legacy },
        Part { places: &[UPDATE, RESTART], every: Duration::from_secs(120), read: update::state },
        Part { places: &[AWAITING], every: HOUR, read: update::waiting },
        Part { places: &[INSTALLED], every: HOUR, read: update::history },
        Part { places: &[SYSTEM, CONTROL], every: Duration::from_secs(120), read: shield::system },
        Part { places: &[AUDIT], every: HOUR, read: shield::audit },
        Part { places: &[ROOTS], every: HOUR, read: trust::roots },
        Part { places: &[CAMERA, MICROPHONE, LOCATION], every: Duration::from_secs(5), read: crate::consent::lines },
    ],
);

pub fn section(_: &Metrics) -> Data {
    PAGE.show()
}

pub fn invalidate() {
    PAGE.invalidate();
}

/// Um valor de 0 ou 1 do registro, em palavras; `None` = o Windows não diz.
fn switch(value: Option<u32>) -> &'static str {
    match value {
        None => "Não informado",
        Some(0) => "Desativado",
        Some(_) => "Ativado",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn seguranca_desta_maquina() {
        super::PAGE.print();
    }
}
