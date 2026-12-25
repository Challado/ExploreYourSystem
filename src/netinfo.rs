//! Os adaptadores de rede, um a um: taxas, picos, totais, pacotes, erros e
//! endereços — o que a página Rede mostra no detalhe.

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetIfEntry, GetIfTable2, MIBICMPSTATS_EX_XPSP1,
    GetIcmpStatisticsEx, GetIpStatisticsEx, GetTcpStatisticsEx, GetUdpStatisticsEx, IP_ADAPTER_ADDRESSES_LH, MIB_ICMP_EX_XPSP1, MIB_IF_TABLE2, MIB_IFROW,
    MIB_IPSTATS_LH, MIB_TCPSTATS_LH, MIB_UDPSTATS,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR};

use crate::metrics::History;

/// Os endereços de um adaptador (lidos de vez em quando: mudam pouco).
#[derive(Default, Clone)]
pub struct Addresses {
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
    pub gateways: Vec<String>,
    pub dns: Vec<String>,
    pub dhcp: bool,
}

/// Os contadores de um sentido (recebimento ou envio), como o Windows os dá.
#[derive(Default, Clone, Copy)]
pub struct Counters {
    pub octets: u64,
    pub unicast_packets: u64,
    pub other_packets: u64,
    pub discards: u64,
    pub errors: u64,
    /// Só existe no recebimento.
    pub unknown_protocols: u64,
    pub unicast_octets: u64,
    pub multicast_octets: u64,
    pub broadcast_octets: u64,
}

/// A página Rede está mostrando as estatísticas de protocolo? Só então são lidas.
pub static WANT_PROTOCOLS: AtomicBool = AtomicBool::new(false);

/// Um grupo de estatísticas de protocolo: nome e linhas (rótulo, IPv4, IPv6).
pub type ProtocolGroup = (&'static str, Vec<(&'static str, u64, u64)>);
/// As duas linhas de onde sai a parte dos segmentos que se repetiu.
pub const SENT_SEGMENTS: &str = "Segmentos enviados";
pub const REPEATED_SEGMENTS: &str = "Segmentos retransmitidos";

pub struct Adapter {
    luid: u64,
    /// Índice da interface no Windows.
    pub index: u32,
    /// Tipo segundo a IANA (6 Ethernet, 71 Wi-Fi…), como número.
    pub kind_code: u32,
    /// Unidade máxima de transmissão, em bytes.
    pub mtu: u32,
    /// Estado administrativo (1 ativo, 2 inativo, 3 em teste).
    pub admin: i32,
    /// Estado operacional (1 ativo, 2 inativo, 3 teste, 4 desconhecido, 5 dormente, 6 ausente, 7 camada inferior inativa).
    pub oper: i32,
    /// Estado da mídia (0 desconhecido, 1 conectada, 2 desconectada).
    pub media: i32,
    /// Velocidades de transmissão e recepção, em bits por segundo.
    pub link: (u64, u64),
    pub guid: String,
    /// Placa de verdade (as outras são virtuais: VPN, máquina virtual).
    pub hardware: bool,
    /// `InterfaceAndOperStatusFlags`, na ordem do Windows (ver `states`).
    pub flags: u8,
    /// Como a conexão é feita (1 dedicada, 2 passiva, 3 sob demanda).
    pub connection: i32,
    /// O tipo do túnel (0 = não é um).
    pub tunnel: i32,
    /// Quando o estado operacional mudou pela última vez, em centésimos de
    /// segundo desde a partida do sistema (0 = o Windows não informa).
    pub last_change: u32,
    /// Quando o programa viu o estado operacional mudar (FILETIME), se viu.
    pub oper_changed: Option<i64>,
    pub incoming: Counters,
    pub outgoing: Counters,
    /// Tamanho da fila de saída, em pacotes.
    pub out_queue: u64,
    /// Pacotes por segundo agora, e os picos.
    pub packets_down: f64,
    pub packets_up: f64,
    pub peak_packets: (f64, f64),
    pub history_packets_down: History,
    pub history_packets_up: History,
    /// Desde quando o programa acompanha esta interface.
    pub since: Instant,
    /// Nome dado pelo Windows ("Ethernet", "Wi-Fi").
    pub name: String,
    /// Nome do dispositivo.
    pub description: String,
    pub kind: &'static str,
    pub connected: bool,
    /// Velocidade do enlace, em bits por segundo (0 = desconhecida).
    pub speed: u64,
    pub mac: String,
    /// Bytes por segundo agora.
    pub down: f64,
    pub up: f64,
    /// Maiores taxas vistas desde que o programa começou a olhar.
    pub peak_down: f64,
    pub peak_up: f64,
    /// Totais desde que o Windows ligou a interface.
    pub received: u64,
    pub sent: u64,
    /// Totais desde que o programa começou a olhar.
    pub session_received: u64,
    pub session_sent: u64,
    pub packets: (u64, u64),
    pub errors: (u64, u64),
    pub discards: (u64, u64),
    pub addresses: Addresses,
    pub history_down: History,
    pub history_up: History,
    previous: Option<(u64, u64, Instant)>,
    previous_packets: (u64, u64),
    seen: bool,
}

#[derive(Default)]
pub struct Network {
    pub adapters: Vec<Adapter>,
    /// Pacotes por segundo somados nas placas de verdade ativas.
    pub packets_down: f64,
    pub packets_up: f64,
    pub history_packets_down: Option<History>,
    pub history_packets_up: Option<History>,
    /// Estatísticas de IP, TCP e UDP (só lidas com `WANT_PROTOCOLS`).
    pub protocols: Vec<ProtocolGroup>,
    /// Leituras desde a última consulta de endereços.
    age: u32,
    buffer: Vec<u64>,
}

fn braced(guid: &windows::core::GUID) -> String {
    format!("{{{guid:?}}}")
}

/// O nome que cada interface tem agora e o identificador dela, que não muda.
pub fn names() -> Vec<(String, String)> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) }.0 != 0 || table.is_null() {
        return Vec::new();
    }
    // SAFETY: a tabela vem com `NumEntries` linhas e é liberada logo abaixo.
    let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
    let out = rows.iter().map(|row| (text(&row.Alias), braced(&row.InterfaceGuid))).collect();
    unsafe { FreeMibTable(table as *const c_void) };
    out
}

fn text(units: &[u16]) -> String {
    String::from_utf16_lossy(&units[..units.iter().position(|&c| c == 0).unwrap_or(units.len())])
}

/// Troca o texto só se ele mudou: isto roda a cada leitura.
fn renew(old: &mut String, units: &[u16]) {
    let length = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    if !old.encode_utf16().eq(units[..length].iter().copied()) {
        *old = text(units);
    }
}

fn mac_text(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join("-")
}

fn same_mac(text: &str, bytes: &[u8]) -> bool {
    text.len() == (bytes.len() * 3).saturating_sub(1) && text.split('-').zip(bytes).all(|(hex, byte)| u8::from_str_radix(hex, 16) == Ok(*byte))
}

impl Adapter {
    /// O que o Windows assinala da interface e que o estado não diz.
    pub fn states(&self) -> Vec<&'static str> {
        const FLAGS: [(u8, &str); 4] = [
            (1 << 3, "a rede ainda não a autenticou"),
            (1 << 4, "sem cabo ou sem sinal"),
            (1 << 5, "em pausa"),
            (1 << 6, "em baixo consumo"),
        ];
        FLAGS.iter().filter(|(bit, _)| self.flags & bit != 0).map(|(_, text)| *text).collect()
    }

    /// Como o túnel leva os pacotes ("" = não é um túnel).
    pub fn tunnel_name(&self) -> &'static str {
        match self.tunnel {
            0 => "",
            2 => "direto",
            11 => "6to4",
            13 => "ISATAP",
            14 => "Teredo",
            15 => "IP-HTTPS",
            _ => "de outro tipo",
        }
    }

    /// Quanto do enlace está em uso, em %, e o sentido mais cheio (`true` = recebendo). O
    /// envio e o recebimento têm, cada um, a sua velocidade: um túnel, o 4G e o Wi-Fi as têm diferentes.
    pub fn busiest(&self) -> Option<(f64, bool)> {
        busiest((self.down, self.up), self.link).filter(|_| self.connected)
    }
}

/// `rates` = bytes por segundo recebidos e enviados; `link` = bits por segundo de envio e de recebimento.
fn busiest(rates: (f64, f64), link: (u64, u64)) -> Option<(f64, bool)> {
    let share = |rate: f64, speed: u64| (speed > 0).then(|| rate * 800.0 / speed as f64);
    match (share(rates.0, link.1), share(rates.1, link.0)) {
        (Some(down), Some(up)) => Some(if up > down { (up, false) } else { (down, true) }),
        (down, up) => down.map(|share| (share, true)).or(up.map(|share| (share, false))),
    }
}

fn kind_of(kind: u32) -> &'static str {
    match kind {
        6 => "Ethernet",
        71 => "Wi-Fi",
        23 => "PPP (VPN ou discagem)",
        53 => "Virtual",
        131 => "Túnel",
        243 | 244 => "Banda larga móvel",
        _ => "Rede",
    }
}

/// O endereço de um `SOCKADDR` como texto ("" se não for IPv4 nem IPv6).
///
/// # Safety
/// `address` precisa apontar para um sockaddr válido do tamanho da sua família.
unsafe fn address_text(address: *const SOCKADDR) -> String {
    if address.is_null() {
        return String::new();
    }
    unsafe {
        let bytes = address as *const u8;
        match (*address).sa_family {
            // sockaddr_in: família (2), porta (2), endereço (4).
            family if family == AF_INET => std::net::Ipv4Addr::from(*(bytes.add(4) as *const [u8; 4])).to_string(),
            // sockaddr_in6: família (2), porta (2), fluxo (4), endereço (16).
            family if family == AF_INET6 => std::net::Ipv6Addr::from(*(bytes.add(8) as *const [u8; 16])).to_string(),
            _ => String::new(),
        }
    }
}

/// As mensagens de controle, por tipo: o número de cada um em IPv4 e em IPv6.
fn messages(stats: [&MIBICMPSTATS_EX_XPSP1; 2]) -> Vec<(&'static str, u64, u64)> {
    const KINDS: [(&str, usize, usize); 8] = [
        ("Pedidos de eco (ping)", 8, 128),
        ("Respostas de eco", 0, 129),
        ("Destino inalcançável", 3, 1),
        ("Tempo esgotado no caminho", 11, 3),
        ("Avisos de rota melhor", 5, 137),
        ("Procura de vizinho", usize::MAX, 135),
        ("Resposta de vizinho", usize::MAX, 136),
        ("Anúncios de roteador", 9, 134),
    ];
    let [v4, v6] = stats;
    let mut out = vec![("Mensagens", v4.dwMsgs as u64, v6.dwMsgs as u64), ("Mensagens com erro", v4.dwErrors as u64, v6.dwErrors as u64)];
    let count = |stats: &MIBICMPSTATS_EX_XPSP1, kind: usize| stats.rgdwTypeCount.get(kind).map_or(0, |count| *count as u64);
    out.extend(KINDS.iter().map(|(name, a, b)| (*name, count(v4, *a), count(v6, *b))));
    out
}

impl Network {
    /// Lê os contadores de todas as interfaces e atualiza taxas e históricos.
    /// `record` diz se a leitura entra no histórico (alguém está olhando).
    pub fn read(&mut self, now: Instant, record: bool) {
        const HARDWARE: u8 = 0b0000_0001;
        const FILTER: u8 = 0b0000_0010;
        const LOOPBACK: u32 = 24;

        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if unsafe { GetIfTable2(&mut table) }.0 != 0 || table.is_null() {
            return;
        }
        for adapter in &mut self.adapters {
            adapter.seen = false;
        }
        // SAFETY: a tabela vem com `NumEntries` linhas e é liberada logo abaixo.
        let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
        for row in rows {
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            let up = row.OperStatus == IfOperStatusUp;
            // A placa de verdade, ou uma virtual (VPN, máquina virtual) em uso.
            // As interfaces de filtro repetem o tráfego da placa: ficam de fora.
            // Entram todas, ativas ou não, físicas ou virtuais: quem escolhe o
            // que ver é o filtro da página Rede.
            let wanted = flags & FILTER == 0 && row.Type != LOOPBACK;
            if !wanted {
                continue;
            }
            let luid = unsafe { row.InterfaceLuid.Value };
            let index = match self.adapters.iter().position(|a| a.luid == luid) {
                Some(index) => index,
                None => {
                    self.adapters.push(Adapter {
                        luid,
                        index: row.InterfaceIndex,
                        kind_code: row.Type,
                        mtu: row.Mtu,
                        admin: 0,
                        oper: 0,
                        media: 0,
                        link: (0, 0),
                        guid: braced(&row.InterfaceGuid),
                        hardware: false,
                        flags: 0,
                        connection: 0,
                        tunnel: 0,
                        last_change: 0,
                        oper_changed: None,
                        incoming: Counters::default(),
                        outgoing: Counters::default(),
                        out_queue: 0,
                        packets_down: 0.0,
                        packets_up: 0.0,
                        peak_packets: (0.0, 0.0),
                        history_packets_down: History::new(),
                        history_packets_up: History::new(),
                        since: now,
                        name: String::new(),
                        description: String::new(),
                        kind: kind_of(row.Type),
                        connected: up,
                        speed: 0,
                        mac: String::new(),
                        down: 0.0,
                        up: 0.0,
                        peak_down: 0.0,
                        peak_up: 0.0,
                        received: row.InOctets,
                        sent: row.OutOctets,
                        session_received: 0,
                        session_sent: 0,
                        packets: (0, 0),
                        errors: (0, 0),
                        discards: (0, 0),
                        addresses: Addresses::default(),
                        history_down: History::new(),
                        history_up: History::new(),
                        previous: None,
                        previous_packets: (0, 0),
                        seen: true,
                    });
                    // Um adaptador novo pede os endereços já.
                    self.age = u32::MAX;
                    self.adapters.len() - 1
                }
            };
            let adapter = &mut self.adapters[index];
            adapter.seen = true;
            // O nome, o endereço e o resto podem mudar com ela em uso: trocar o nome da conexão ou o
            // endereço físico não cria outra interface.
            renew(&mut adapter.name, &row.Alias);
            renew(&mut adapter.description, &row.Description);
            let length = (row.PhysicalAddressLength as usize).min(row.PhysicalAddress.len());
            if !same_mac(&adapter.mac, &row.PhysicalAddress[..length]) {
                adapter.mac = mac_text(&row.PhysicalAddress[..length]);
            }
            adapter.hardware = flags & HARDWARE != 0;
            (adapter.flags, adapter.connection, adapter.tunnel) = (flags, row.ConnectionType.0, row.TunnelType.0);
            (adapter.index, adapter.kind_code, adapter.kind) = (row.InterfaceIndex, row.Type, kind_of(row.Type));
            adapter.connected = up;
            // Desconectada, a placa informa uma velocidade sem sentido.
            adapter.speed = if up && row.ReceiveLinkSpeed < u64::MAX / 2 { row.ReceiveLinkSpeed } else { 0 };
            let packets = (row.InUcastPkts + row.InNUcastPkts, row.OutUcastPkts + row.OutNUcastPkts);
            adapter.mtu = row.Mtu;
            adapter.admin = row.AdminStatus.0;
            // O Windows atual não diz quando o estado mudou: anota quando vê mudar.
            if adapter.oper != 0 && adapter.oper != row.OperStatus.0 {
                let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                adapter.oper_changed = Some(((unix + 11_644_473_600) * 10_000_000) as i64);
            }
            adapter.oper = row.OperStatus.0;
            adapter.media = row.MediaConnectState.0;
            let sane = |speed: u64| if speed < u64::MAX / 2 { speed } else { 0 };
            adapter.link = (sane(row.TransmitLinkSpeed), sane(row.ReceiveLinkSpeed));
            adapter.incoming = Counters {
                octets: row.InOctets,
                unicast_packets: row.InUcastPkts,
                other_packets: row.InNUcastPkts,
                discards: row.InDiscards,
                errors: row.InErrors,
                unknown_protocols: row.InUnknownProtos,
                unicast_octets: row.InUcastOctets,
                multicast_octets: row.InMulticastOctets,
                broadcast_octets: row.InBroadcastOctets,
            };
            adapter.outgoing = Counters {
                octets: row.OutOctets,
                unicast_packets: row.OutUcastPkts,
                other_packets: row.OutNUcastPkts,
                discards: row.OutDiscards,
                errors: row.OutErrors,
                unknown_protocols: 0,
                unicast_octets: row.OutUcastOctets,
                multicast_octets: row.OutMulticastOctets,
                broadcast_octets: row.OutBroadcastOctets,
            };
            adapter.out_queue = row.OutQLen;
            if let Some((received, sent, at)) = adapter.previous {
                let seconds = now.duration_since(at).as_secs_f64();
                if seconds > 0.0 {
                    adapter.packets_down = packets.0.saturating_sub(adapter.previous_packets.0) as f64 / seconds;
                    adapter.packets_up = packets.1.saturating_sub(adapter.previous_packets.1) as f64 / seconds;
                    adapter.peak_packets = (adapter.peak_packets.0.max(adapter.packets_down), adapter.peak_packets.1.max(adapter.packets_up));
                }
                // saturating: os contadores zeram quando a interface é reiniciada.
                let (more_in, more_out) = (row.InOctets.saturating_sub(received), row.OutOctets.saturating_sub(sent));
                if seconds > 0.0 {
                    adapter.down = more_in as f64 / seconds;
                    adapter.up = more_out as f64 / seconds;
                }
                adapter.session_received += more_in;
                adapter.session_sent += more_out;
                adapter.peak_down = adapter.peak_down.max(adapter.down);
                adapter.peak_up = adapter.peak_up.max(adapter.up);
            }
            adapter.previous = Some((row.InOctets, row.OutOctets, now));
            adapter.received = row.InOctets;
            adapter.sent = row.OutOctets;
            adapter.previous_packets = packets;
            adapter.packets = packets;
            adapter.errors = (row.InErrors, row.OutErrors);
            adapter.discards = (row.InDiscards, row.OutDiscards);
            if record {
                adapter.history_down.push(adapter.down as f32);
                adapter.history_up.push(adapter.up as f32);
                adapter.history_packets_down.push(adapter.packets_down as f32);
                adapter.history_packets_up.push(adapter.packets_up as f32);
            }
        }
        unsafe { FreeMibTable(table as *const c_void) };
        // Quem sumiu (pendrive de rede, VPN desfeita) sai da lista.
        self.adapters.retain(|a| a.seen);
        // Conectados primeiro, depois por nome.
        self.adapters.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));

        // O total em pacotes, nas mesmas placas que o total em bytes soma.
        let total = |pick: fn(&Adapter) -> f64| self.adapters.iter().filter(|a| a.hardware && a.connected).map(pick).sum::<f64>();
        self.packets_down = total(|a| a.packets_down);
        self.packets_up = total(|a| a.packets_up);
        if record {
            self.history_packets_down.get_or_insert_with(History::new).push(self.packets_down as f32);
            self.history_packets_up.get_or_insert_with(History::new).push(self.packets_up as f32);
        }

        self.age = self.age.saturating_add(1);
        if self.age >= 10 {
            self.age = 0;
            self.read_addresses();
            self.read_last_changes();
        }
        if WANT_PROTOCOLS.load(Ordering::Relaxed) {
            self.read_protocols();
        }
    }

    /// Quando cada interface mudou de estado: só a tabela antiga informa.
    fn read_last_changes(&mut self) {
        for adapter in &mut self.adapters {
            let mut row = MIB_IFROW { dwIndex: adapter.index, ..Default::default() };
            if unsafe { GetIfEntry(&mut row) } == 0 {
                adapter.last_change = row.dwLastChange;
            }
        }
    }

    /// IP, TCP e UDP, em IPv4 e IPv6, desde a partida do sistema.
    fn read_protocols(&mut self) {
        const FAMILIES: [u32; 2] = [2, 23]; // AF_INET, AF_INET6
        let mut ip = [MIB_IPSTATS_LH::default(); 2];
        let mut tcp = [MIB_TCPSTATS_LH::default(); 2];
        let mut udp = [MIB_UDPSTATS::default(); 2];
        let mut icmp = [MIB_ICMP_EX_XPSP1::default(); 2];
        for (i, family) in FAMILIES.into_iter().enumerate() {
            unsafe {
                GetIpStatisticsEx(&mut ip[i], family);
                GetTcpStatisticsEx(&mut tcp[i], family);
                GetUdpStatisticsEx(&mut udp[i], family);
                GetIcmpStatisticsEx(&mut icmp[i], family);
            }
        }
        // Os que passam de 32 bits numa máquina ligada há dias: os novos os dão por inteiro.
        let wide_tcp = FAMILIES.map(crate::compat::tcp_segments);
        let wide_udp = FAMILIES.map(crate::compat::udp_datagrams);
        let segments = |i: usize| wide_tcp[i].unwrap_or((tcp[i].dwInSegs as u64, tcp[i].dwOutSegs as u64));
        let datagrams = |i: usize| wide_udp[i].unwrap_or((udp[i].dwInDatagrams as u64, udp[i].dwOutDatagrams as u64));
        let row = |label: &'static str, a: u32, b: u32| (label, a as u64, b as u64);
        self.protocols = vec![
            (
                "IP — Recebimento",
                vec![
                    row("Datagramas recebidos", ip[0].dwInReceives, ip[1].dwInReceives),
                    row("Entregues aos protocolos", ip[0].dwInDelivers, ip[1].dwInDelivers),
                    row("Erros de cabeçalho", ip[0].dwInHdrErrors, ip[1].dwInHdrErrors),
                    row("Erros de endereço", ip[0].dwInAddrErrors, ip[1].dwInAddrErrors),
                    row("Protocolo desconhecido", ip[0].dwInUnknownProtos, ip[1].dwInUnknownProtos),
                    row("Descartados", ip[0].dwInDiscards, ip[1].dwInDiscards),
                    row("Remontagens pedidas", ip[0].dwReasmReqds, ip[1].dwReasmReqds),
                    row("Remontagens feitas", ip[0].dwReasmOks, ip[1].dwReasmOks),
                    row("Remontagens falhas", ip[0].dwReasmFails, ip[1].dwReasmFails),
                ],
            ),
            (
                "IP — Envio",
                vec![
                    row("Datagramas pedidos para envio", ip[0].dwOutRequests, ip[1].dwOutRequests),
                    row("Encaminhados", ip[0].dwForwDatagrams, ip[1].dwForwDatagrams),
                    row("Descartados", ip[0].dwOutDiscards, ip[1].dwOutDiscards),
                    row("Descartados no roteamento", ip[0].dwRoutingDiscards, ip[1].dwRoutingDiscards),
                    row("Sem rota", ip[0].dwOutNoRoutes, ip[1].dwOutNoRoutes),
                    row("Fragmentados", ip[0].dwFragOks, ip[1].dwFragOks),
                    row("Fragmentos criados", ip[0].dwFragCreates, ip[1].dwFragCreates),
                    row("Falhas de fragmentação", ip[0].dwFragFails, ip[1].dwFragFails),
                    row("Interfaces conhecidas", ip[0].dwNumIf, ip[1].dwNumIf),
                    row("Endereços desta máquina", ip[0].dwNumAddr, ip[1].dwNumAddr),
                    row("Rotas conhecidas", ip[0].dwNumRoutes, ip[1].dwNumRoutes),
                    row("Saltos que um pacote aguenta (TTL)", ip[0].dwDefaultTTL, ip[1].dwDefaultTTL),
                    row("Segundos à espera dos fragmentos", ip[0].dwReasmTimeout, ip[1].dwReasmTimeout),
                ],
            ),
            (
                "TCP",
                vec![
                    row("Conexões estabelecidas agora", tcp[0].dwCurrEstab, tcp[1].dwCurrEstab),
                    row("Conexões abertas por nós (ativas)", tcp[0].dwActiveOpens, tcp[1].dwActiveOpens),
                    row("Conexões aceitas (passivas)", tcp[0].dwPassiveOpens, tcp[1].dwPassiveOpens),
                    row("Tentativas que falharam", tcp[0].dwAttemptFails, tcp[1].dwAttemptFails),
                    row("Conexões reiniciadas", tcp[0].dwEstabResets, tcp[1].dwEstabResets),
                    ("Segmentos recebidos", segments(0).0, segments(1).0),
                    (SENT_SEGMENTS, segments(0).1, segments(1).1),
                    row(REPEATED_SEGMENTS, tcp[0].dwRetransSegs, tcp[1].dwRetransSegs),
                    row("Segmentos com erro", tcp[0].dwInErrs, tcp[1].dwInErrs),
                    row("Reinícios enviados (RST)", tcp[0].dwOutRsts, tcp[1].dwOutRsts),
                    row("Conexões na tabela", tcp[0].dwNumConns, tcp[1].dwNumConns),
                    row("Menor espera antes de repetir (ms)", tcp[0].dwRtoMin, tcp[1].dwRtoMin),
                    row("Maior espera antes de repetir (ms)", tcp[0].dwRtoMax, tcp[1].dwRtoMax),
                ],
            ),
            (
                "UDP",
                vec![
                    ("Datagramas recebidos", datagrams(0).0, datagrams(1).0),
                    ("Datagramas enviados", datagrams(0).1, datagrams(1).1),
                    row("Recebidos sem porta aberta", udp[0].dwNoPorts, udp[1].dwNoPorts),
                    row("Recebidos com erro", udp[0].dwInErrors, udp[1].dwInErrors),
                    row("Portas em escuta", udp[0].dwNumAddrs, udp[1].dwNumAddrs),
                ],
            ),
            ("ICMP — Recebimento", messages([&icmp[0].icmpInStats, &icmp[1].icmpInStats])),
            ("ICMP — Envio", messages([&icmp[0].icmpOutStats, &icmp[1].icmpOutStats])),
        ];
    }

    /// Endereços, gateways e DNS de cada adaptador.
    fn read_addresses(&mut self) {
        const ERROR_BUFFER_OVERFLOW: u32 = 111;
        const DHCP_ENABLED: u32 = 0x0004;
        let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
        if self.buffer.is_empty() {
            self.buffer.resize(4096, 0);
        }
        let mut found: HashMap<u64, Addresses> = HashMap::new();
        unsafe {
            for _ in 0..3 {
                let mut bytes = (self.buffer.len() * 8) as u32;
                let first = self.buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
                // Família 0 = IPv4 e IPv6.
                match GetAdaptersAddresses(0, flags, None, Some(first), &mut bytes) {
                    0 => {
                        let mut adapter = first;
                        while !adapter.is_null() {
                            let a = &*adapter;
                            let mut info = Addresses { dhcp: a.Anonymous2.Flags & DHCP_ENABLED != 0, ..Default::default() };
                            let mut unicast = a.FirstUnicastAddress;
                            while !unicast.is_null() {
                                let address = address_text((*unicast).Address.lpSockaddr);
                                if address.contains(':') {
                                    info.ipv6.push(address);
                                } else if !address.is_empty() {
                                    info.ipv4.push(address);
                                }
                                unicast = (*unicast).Next;
                            }
                            let mut gateway = a.FirstGatewayAddress;
                            while !gateway.is_null() {
                                let address = address_text((*gateway).Address.lpSockaddr);
                                if !address.is_empty() {
                                    info.gateways.push(address);
                                }
                                gateway = (*gateway).Next;
                            }
                            let mut server = a.FirstDnsServerAddress;
                            while !server.is_null() {
                                let address = address_text((*server).Address.lpSockaddr);
                                // Os fec0:… são os DNS "de fábrica" do IPv6, que ninguém usa.
                                if !address.is_empty() && !address.starts_with("fec0:") {
                                    info.dns.push(address);
                                }
                                server = (*server).Next;
                            }
                            found.insert(a.Luid.Value, info);
                            adapter = a.Next;
                        }
                        break;
                    }
                    ERROR_BUFFER_OVERFLOW => self.buffer.resize((bytes as usize).div_ceil(8) + 64, 0),
                    _ => break,
                }
            }
        }
        for adapter in &mut self.adapters {
            adapter.addresses = found.remove(&adapter.luid).unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_sentido_mais_cheio() {
        // Uma ADSL: 100 Mbit/s para receber e 10 para enviar. 1 MB/s de envio a enche mais do que 2 de recebimento.
        assert_eq!(busiest((2e6, 1e6), (10_000_000, 100_000_000)), Some((80.0, false)));
        assert_eq!(busiest((2e6, 0.0), (10_000_000, 100_000_000)), Some((16.0, true)));
        assert_eq!(busiest((1.0, 1.0), (0, 0)), None);
        assert_eq!(busiest((1e6, 1e6), (0, 80_000_000)), Some((10.0, true)));
    }

    #[test]
    fn o_nome_e_o_endereco_se_renovam() {
        let units: Vec<u16> = "Ethernet 2\0lixo".encode_utf16().collect();
        let mut name = "Ethernet".to_string();
        renew(&mut name, &units);
        assert_eq!(name, "Ethernet 2");
        assert_eq!(mac_text(&[0, 0x1A, 0xFF]), "00-1A-FF");
        assert!(same_mac("00-1A-FF", &[0, 0x1A, 0xFF]) && same_mac("", &[]) && !same_mac("", &[0]) && !same_mac("00-1A-FE", &[0, 0x1A, 0xFF]));
    }
}
