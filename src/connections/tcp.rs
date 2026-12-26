//! O que o próprio TCP do Windows sabe de cada conexão: quem a começou, a demora, o que se
//! repetiu, o que a segura e a banda que ele estima. São contadores do Windows, que nascem
//! desligados e acabam com a conexão; aqui se ligam, se leem e se desligam.

use std::collections::HashMap;
use std::mem::offset_of;
use std::net::IpAddr;
use std::time::Duration;

use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Networking::WinSock::{IN6_ADDR, IN6_ADDR_0};

use super::{MOCK, Owner, Socket};
use crate::kept::Kept;
use crate::sensors::u32_at;

/// A conexão, na forma que estas perguntas pedem.
enum Place {
    Four(MIB_TCPROW_LH),
    Six(MIB_TCP6ROW),
}

impl Place {
    fn of(socket: &Socket) -> Option<Self> {
        match &socket.owner {
            Owner::Tcp(r) => Some(Self::Four(MIB_TCPROW_LH { Anonymous: MIB_TCPROW_LH_0 { dwState: r.dwState }, dwLocalAddr: r.dwLocalAddr, dwLocalPort: r.dwLocalPort, dwRemoteAddr: r.dwRemoteAddr, dwRemotePort: r.dwRemotePort })),
            Owner::Tcp6(r) => {
                let ip = |raw: [u8; 16]| IN6_ADDR { u: IN6_ADDR_0 { Byte: raw } };
                Some(Self::Six(MIB_TCP6ROW { State: MIB_TCP_STATE(r.dwState as i32), LocalAddr: ip(r.ucLocalAddr), dwLocalScopeId: r.dwLocalScopeId, dwLocalPort: r.dwLocalPort, RemoteAddr: ip(r.ucRemoteAddr), dwRemoteScopeId: r.dwRemoteScopeId, dwRemotePort: r.dwRemotePort }))
            }
            _ => None,
        }
    }

    fn get(&self, kind: TCP_ESTATS_TYPE, choice: Option<&mut [u8]>, fixed: Option<&mut [u8]>, found: Option<&mut [u8]>) -> bool {
        // SAFETY: a linha vem da tabela do Windows; as áreas têm o tamanho das estruturas pedidas.
        unsafe {
            match self {
                Self::Four(row) => GetPerTcpConnectionEStats(row, kind, choice, 0, fixed, 0, found, 0) == 0,
                Self::Six(row) => GetPerTcp6ConnectionEStats(row, kind, choice, 0, fixed, 0, found, 0) == 0,
            }
        }
    }

    fn set(&self, kind: TCP_ESTATS_TYPE, choice: &[u8]) {
        // SAFETY: como em `get`.
        unsafe {
            match self {
                Self::Four(row) => SetPerTcpConnectionEStats(row, kind, choice, 0, 0),
                Self::Six(row) => SetPerTcp6ConnectionEStats(row, kind, choice, 0, 0),
            };
        }
    }

    /// Lê uma das medidas, e a liga (`on`) ou para (`!on`) se ainda não estava assim. Só vale o que
    /// o Windows diz estar mesmo coletando. `on` e `off` são a escolha inteira, como ele a guarda.
    fn read(&self, kind: TCP_ESTATS_TYPE, switch: [&[u8]; 2], size: usize, on: bool) -> Option<Vec<u8>> {
        let (mut collecting, mut found) = (vec![0u8; switch[0].len()], vec![0u8; size]);
        if !self.get(kind, Some(&mut collecting), None, Some(&mut found)) {
            return None;
        }
        let running = collecting[0] != 0;
        if running != on {
            self.set(kind, switch[usize::from(on)]);
        }
        (on && running).then_some(found)
    }
}

/// O que o TCP mediu do caminho; os tempos em ms.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Path {
    pub now: u32,
    pub least: u32,
    pub most: u32,
    /// Quanto a demora varia.
    pub wavers: u32,
    /// Quanto ele espera por uma confirmação antes de repetir.
    pub patience: u32,
    /// Pacotes e bytes repetidos, e quantas vezes a espera se esgotou.
    pub again: u32,
    pub again_bytes: u32,
    pub expired: u32,
    /// O maior pacote que passa inteiro.
    pub segment: u32,
}

/// Por quanto tempo (ms) cada um segurou o envio, e quanto pode estar a caminho (bytes).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Brakes {
    pub receiver: u32,
    pub network: u32,
    pub sender: u32,
    pub window: u32,
}

#[derive(Clone, Copy, Default)]
pub struct Measures {
    pub path: Option<Path>,
    pub brakes: Option<Brakes>,
    /// A banda estimada, em bits por segundo: para enviar e para receber.
    pub band: Option<(u64, u64)>,
    /// Bytes recebidos e enviados.
    pub amount: Option<(u64, u64)>,
}

pub fn measures(socket: &Socket, on: bool) -> Measures {
    let Some(place) = Place::of(socket).filter(|_| !MOCK) else { return Measures::default() };
    // A da banda tem uma chave de quatro bytes para cada sentido; as outras, uma de um byte só.
    const ONE: [&[u8]; 2] = [&[0], &[1]];
    const TWO: [&[u8]; 2] = [&[0; 8], &[1, 0, 0, 0, 1, 0, 0, 0]];
    let read = |kind, switch, size| place.read(kind, switch, size, on);
    Measures {
        path: read(TcpConnectionEstatsPath, ONE, size_of::<TCP_ESTATS_PATH_ROD_v0>()).and_then(|d| path(&d)),
        brakes: read(TcpConnectionEstatsSndCong, ONE, size_of::<TCP_ESTATS_SND_CONG_ROD_v0>()).map(|d| brakes(&d)),
        band: read(TcpConnectionEstatsBandwidth, TWO, size_of::<TCP_ESTATS_BANDWIDTH_ROD_v0>()).map(|d| (u64_at(&d, 0), u64_at(&d, 8))),
        amount: read(TcpConnectionEstatsData, ONE, size_of::<TCP_ESTATS_DATA_ROD_v0>()).map(|d| (u64_at(&d, offset_of!(TCP_ESTATS_DATA_ROD_v0, DataBytesIn)), u64_at(&d, 0))),
    }
}

fn u64_at(d: &[u8], offset: usize) -> u64 {
    u32_at(d, offset) as u64 | (u32_at(d, offset + 4) as u64) << 32
}

/// `TCP_ESTATS_PATH_ROD_v0`: o que interessa dela, se já houve o que medir.
fn path(d: &[u8]) -> Option<Path> {
    macro_rules! at {
        ($field:ident) => {
            u32_at(d, offset_of!(TCP_ESTATS_PATH_ROD_v0, $field))
        };
    }
    let (least, most) = (at!(MinRtt), at!(MaxRtt));
    // Antes da primeira medida o menor vem com todos os bits ligados.
    (at!(CountRtt) > 0 && least != u32::MAX && most < 600_000).then(|| Path {
        now: at!(SmoothedRtt),
        least,
        most,
        wavers: at!(RttVar),
        patience: at!(CurRto),
        again: at!(PktsRetrans),
        again_bytes: at!(BytesRetrans),
        expired: at!(Timeouts),
        segment: at!(CurMss),
    })
}

/// `TCP_ESTATS_SND_CONG_ROD_v0`; o tamanho dela muda entre 32 e 64 bits.
fn brakes(d: &[u8]) -> Brakes {
    macro_rules! at {
        ($field:ident) => {
            u32_at(d, offset_of!(TCP_ESTATS_SND_CONG_ROD_v0, $field))
        };
    }
    Brakes { receiver: at!(SndLimTimeRwin), network: at!(SndLimTimeCwnd), sender: at!(SndLimTimeSnd), window: at!(CurCwnd) }
}

impl Brakes {
    /// Quem mais segurou o envio, e em que parte do tempo.
    pub fn text(&self) -> String {
        let all = self.receiver as u64 + self.network as u64 + self.sender as u64;
        if all == 0 {
            return String::new();
        }
        let part = |time: u32| (time as u64 * 100 + all / 2) / all;
        match self.receiver.max(self.network).max(self.sender) {
            most if most == self.sender => format!("O próprio programa, {} % do tempo", part(most)),
            most if most == self.network => format!("A rede, {} % do tempo", part(most)),
            most => format!("Quem recebe, {} % do tempo", part(most)),
        }
    }
}

/// O começo da conexão: se foi este computador que a pediu, e o maior pacote que o outro lado
/// disse aceitar. Está sempre guardado, sem ligar nada.
pub fn opening(socket: &Socket) -> Option<(bool, u32)> {
    let place = Place::of(socket).filter(|_| !MOCK && socket.remote.is_some())?;
    let mut found = [0u8; size_of::<TCP_ESTATS_SYN_OPTS_ROS_v0>()];
    place.get(TcpConnectionEstatsSynOpts, None, Some(&mut found), None).then(|| (found[0] != 0, u32_at(&found, offset_of!(TCP_ESTATS_SYN_OPTS_ROS_v0, MssRcvd))))
}

/// Uma porta que um programa já prendeu, mas ainda sem escutar nem se ligar a ninguém.
#[derive(Clone, PartialEq, Debug)]
pub struct Held {
    pub local: IpAddr,
    pub port: u16,
    pub pid: u32,
}

/// O que só o WMI (Windows 8 em diante) conta das conexões TCP.
#[derive(Default)]
pub struct Extra {
    pub held: Vec<Held>,
    /// O conjunto de ajustes do TCP que cada uma recebeu.
    pub settings: HashMap<(IpAddr, u16, IpAddr, u16), &'static str>,
}

const SETTINGS: [&str; 5] = ["Internet", "Centro de dados", "Compatível", "Internet, ajustada", "Centro de dados, ajustada"];

fn extra(rows: &[Vec<(String, String)>]) -> Extra {
    const BOUND: u32 = 100;
    let mut out = Extra::default();
    for row in rows {
        let text = |name: &str| row.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value.as_str());
        let ip = |name: &str| text(name).split('%').next().and_then(|ip| ip.parse::<IpAddr>().ok());
        let port = |name: &str| text(name).parse::<u16>().unwrap_or(0);
        let Some(local) = ip("LocalAddress") else { continue };
        if text("State").parse() == Ok(BOUND) {
            out.held.push(Held { local, port: port("LocalPort"), pid: text("OwningProcess").parse().unwrap_or(0) });
        } else if let (Some(remote), Some(setting)) = (ip("RemoteAddress"), text("AppliedSetting").parse::<usize>().ok().and_then(|at| SETTINGS.get(at))) {
            out.settings.insert((local, port("LocalPort"), remote, port("RemotePort")), setting);
        }
    }
    out
}

pub static EXTRA: Kept<Extra> = Kept::new(Duration::from_secs(30), || {
    let asked = "SELECT LocalAddress, LocalPort, RemoteAddress, RemotePort, State, AppliedSetting, OwningProcess FROM MSFT_NetTCPConnection";
    extra(&crate::wmi::query("ROOT\\StandardCimv2", asked, 5000).unwrap_or_default())
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_caminho_de_uma_conexao() {
        let mut d = vec![0u8; size_of::<TCP_ESTATS_PATH_ROD_v0>()];
        assert_eq!((d.len(), path(&d)), (160, None));
        for (offset, value) in [(4, 2u32), (20, 3), (24, 4380), (108, 24), (112, 5), (116, 310), (120, 20), (128, 9), (132, 300), (144, 1460)] {
            d[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(path(&d), Some(Path { now: 24, least: 20, most: 310, wavers: 5, patience: 300, again: 3, again_bytes: 4380, expired: 2, segment: 1460 }));
    }

    #[test]
    fn o_que_segura() {
        assert_eq!(size_of::<TCP_ESTATS_BANDWIDTH_RW_v0>(), 8);
        let one = |receiver, network, sender| Brakes { receiver, network, sender, window: 0 }.text();
        assert_eq!((one(0, 0, 0), one(1, 0, 2)), (String::new(), "O próprio programa, 67 % do tempo".into()));
        assert_eq!((one(5, 95, 0), one(9, 1, 0)), ("A rede, 95 % do tempo".into(), "Quem recebe, 90 % do tempo".into()));
        let mut d = vec![0u8; size_of::<TCP_ESTATS_SND_CONG_ROD_v0>()];
        d[offset_of!(TCP_ESTATS_SND_CONG_ROD_v0, CurCwnd)] = 77;
        d[4] = 8;
        assert_eq!(brakes(&d), Brakes { receiver: 8, window: 77, ..Default::default() });
    }

    #[test]
    fn portas_presas() {
        let row = |state: &str, local: &str, remote: &str, setting: &str| [("LocalAddress", local), ("LocalPort", "5000"), ("RemoteAddress", remote), ("RemotePort", "443"), ("State", state), ("AppliedSetting", setting), ("OwningProcess", "7")].map(|(a, b)| (a.to_string(), b.to_string())).to_vec();
        let found = extra(&[row("100", "0.0.0.0", "0.0.0.0", ""), row("5", "10.0.0.2", "1.1.1.1", "0"), row("5", "fe80::1%12", "fe80::2%12", "9"), row("5", "", "", "")]);
        assert_eq!(found.held, [Held { local: "0.0.0.0".parse().unwrap(), port: 5000, pid: 7 }]);
        assert_eq!(found.settings.into_iter().collect::<Vec<_>>(), [(("10.0.0.2".parse().unwrap(), 5000, "1.1.1.1".parse().unwrap(), 443), "Internet")]);
    }
}
