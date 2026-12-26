//! O que é do computador inteiro: a identidade dele na rede, o proxy, os nomes, os
//! contadores dos protocolos, os compartilhamentos, a discagem e o que já deu errado.

use super::address::range;
use super::*;
use crate::reg::Key;
use crate::sys::{dotted, table_at, u16_at, u32_at, windows, windows_folder};
use crate::win::wsock::{WSACleanup, WSAStartup, WSCEnumProtocols, WSCGetProviderPath, gethostbyname, gethostname};
use crate::aw;

fn local(path: &str) -> Option<Key> {
    Key::open(HKLM, path)
}

fn of(key: &Option<Key>, name: &str) -> String {
    key.as_ref().and_then(|key| key.text(name)).unwrap_or_default().trim().to_string()
}

const SERVICES: &str = "System\\CurrentControlSet\\Services";

/// O que não muda a cada instante.
pub fn all() -> Vec<Entry> {
    let mut out = identity();
    out.extend(reach());
    out.extend(proxy());
    out.extend(cache());
    out.extend(files());
    out.extend(ports());
    out.extend(tcp());
    out.extend(components());
    out.extend(library());
    out.extend(firewall());
    out.extend(shares());
    out.extend(faults());
    out
}

// --- Identificação ----------------------------------------------------------------------

/// Um texto UTF-16 que a rede do NT alocou; o bloco é devolvido.
unsafe fn given(at: usize) -> String {
    unsafe {
        let text = if at == 0 { String::new() } else { from_wide(at as *const u16) };
        if at != 0 {
            NetApiBufferFree(at);
        }
        text
    }
}

fn identity() -> Vec<Entry> {
    let mut out = Vec::new();
    let nt = windows().nt;
    if let Some((info, _)) = table_at(|to, size| unsafe { GetNetworkParams(to, size) }).filter(|(info, _)| info.len() >= 584) {
        out.push(line(IDENTITY, "Nome na rede", from_page(&info[..132]), tr("o do TCP/IP e do DNS")));
        out.push(line(IDENTITY, "Domínio do DNS", from_page(&info[132..264]), tr("completa o nome")));
        let node = match u32_at(&info, 308) {
            1 => "Difusão",
            2 => "Pergunta ao servidor WINS",
            4 => "Difusão e depois o servidor WINS",
            8 => "Servidor WINS e depois a difusão",
            _ => "",
        };
        out.push(line(IDENTITY, "Procura de nomes antigos (NetBIOS)", if node.is_empty() { String::new() } else { tr(node) }, ""));
        out.push(line(IDENTITY, "Escopo do NetBIOS", from_page(&info[312..572]), ""));
        out.push(line(IDENTITY, "Encaminha pacotes entre as placas", yes_no(u32_at(&info, 572) != 0), tr("com isso ligado, funciona como um roteador")));
        out.push(line(IDENTITY, "Repassa perguntas do WINS", yes_no(u32_at(&info, 576) != 0), ""));
    } else {
        let key = local(&if nt { format!("{SERVICES}\\Tcpip\\Parameters") } else { format!("{SERVICES}\\VxD\\MSTCP") });
        out.push(line(IDENTITY, "Nome na rede", or(of(&key, "HostName"), winsock().1), tr("o do TCP/IP e do DNS")));
        out.push(line(IDENTITY, "Domínio do DNS", of(&key, "Domain"), tr("completa o nome")));
    }
    out.extend(super::address::servers().into_iter().map(|ip| line(IDENTITY, "Servidor DNS", dotted(ip), joined(&[tr("vale para todas as placas"), tr(range(ip))]))));
    let name = read(32, |to, n| {
        let mut n = n;
        aw!(GetComputerNameA / GetComputerNameW(to, &mut n));
    });
    out.push(line(IDENTITY, "Nome para o Windows antigo (NetBIOS)", name, tr("até 15 letras")));
    if nt {
        let (mut joined, mut kind) = (0, 0);
        let known = unsafe { NetGetJoinInformation(0, &mut joined, &mut kind) } == 0;
        let name = unsafe { given(if known { joined } else { 0 }) };
        match kind {
            2 => out.push(line(IDENTITY, "Grupo de trabalho", name, "")),
            3 => out.push(line(IDENTITY, "Domínio do Windows", name, tr("o computador é administrado por ele"))),
            // O NT 4 não diz qual dos dois é.
            _ if !known => {
                let mut info = 0;
                if unsafe { NetWkstaGetInfo(0, 100, &mut info) } == 0 && info != 0 {
                    let group = unsafe { from_wide(*(info as *const usize).add(2) as *const u16) };
                    unsafe { NetApiBufferFree(info) };
                    out.push(line(IDENTITY, "Grupo de trabalho ou domínio", group, ""));
                }
            }
            _ => {}
        }
        out.push(line(IDENTITY, "Descrição na rede", of(&local(&format!("{SERVICES}\\lanmanserver\\parameters")), "srvcomment"), tr("o que os outros veem ao lado do nome")));
    } else {
        let key = local(&format!("{SERVICES}\\VxD\\VNETSUP"));
        out.push(line(IDENTITY, "Grupo de trabalho", of(&key, "Workgroup"), ""));
        out.push(line(IDENTITY, "Descrição na rede", of(&key, "Comment"), tr("o que os outros veem ao lado do nome")));
    }
    let (about, _, addresses) = winsock();
    out.push(line(IDENTITY, "Endereços desta máquina", addresses.iter().map(|ip| dotted(*ip)).collect::<Vec<_>>().join(", "), addresses.first().map_or(String::new(), |ip| tr(range(*ip)))));
    out.push(line(IDENTITY, "Biblioteca de rede (Winsock)", about, ""));
    facts("", out)
}

fn or(value: String, other: String) -> String {
    if value.is_empty() { other } else { value }
}

/// O que a biblioteca de rede diz de si, o nome desta máquina e os endereços dela.
fn winsock() -> (String, String, Vec<u32>) {
    let mut about = [0u8; 512];
    if unsafe { WSAStartup(0x0101, about.as_mut_ptr()) } != 0 {
        return Default::default();
    }
    let title = from_page(&about[4..261]);
    let version = format!("{}.{}", about[2], about[3]);
    let text = if title.contains(&version) { title } else { joined(&[title, version]) };
    let (mut name, mut found) = ([0u8; 256], Vec::new());
    unsafe {
        if gethostname(name.as_mut_ptr(), 255) == 0 {
            let host = gethostbyname(name.as_ptr());
            // `hostent`: o tipo (2 = IPv4), o tamanho e a lista de endereços.
            if !host.is_null() && *host.add(2) as u32 == 4 << 16 | 2 {
                let mut list = *host.add(3) as *const *const [u8; 4];
                while !(*list).is_null() && found.len() < 32 {
                    found.push(u32::from_le_bytes(**list));
                    list = list.add(1);
                }
            }
        }
        WSACleanup();
    }
    (text, from_page(&name), found)
}

/// O que o Windows acha da Internet: ligada, e por onde.
fn reach() -> Vec<Entry> {
    let mut flags = 0;
    let on = match unsafe { InternetGetConnectedState(&mut flags, 0) } {
        -1 => return Vec::new(),
        on => on != 0,
    };
    let by: Vec<String> = [(1, "por discagem"), (2, "pela rede local"), (4, "por um proxy"), (0x20, "trabalhando desligado")].iter().filter(|(bit, _)| flags & bit != 0).map(|(_, by)| tr(by)).collect();
    facts("", vec![line(INTERNET, "Ligada à Internet, segundo o Windows", yes_no(on), by.join(" · "))])
}

fn proxy() -> Vec<Entry> {
    let path = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
    let Some(key) = Key::open(HKCU, path) else { return Vec::new() };
    let on = key.number("ProxyEnable") == Some(1);
    let key = Some(key);
    let detect = Key::open(HKCU, &format!("{path}\\Connections")).and_then(|key| key.bytes("DefaultConnectionSettings")).and_then(|(_, data)| data.get(8).map(|flags| flags & 8 != 0));
    facts(
        "",
        vec![
            line(PROXY, "Usa um servidor proxy", yes_no(on), tr("a escolha de quem usa este computador")),
            line(PROXY, "Servidor", of(&key, "ProxyServer"), if on { String::new() } else { tr("guardado, sem uso") }),
            line(PROXY, "Endereços que vão direto", of(&key, "ProxyOverride"), ""),
            line(PROXY, "Roteiro de configuração (PAC)", of(&key, "AutoConfigURL"), ""),
            line(PROXY, "Procura o proxy da rede sozinho", detect.map_or(String::new(), yes_no), "WPAD"),
        ],
    )
}

// --- Nomes --------------------------------------------------------------------------------

fn record(kind: u16) -> String {
    match kind {
        1 => "A (IPv4)".to_string(),
        2 => tr("NS (servidor de nomes)"),
        5 => tr("CNAME (apelido)"),
        6 => tr("SOA (dono da zona)"),
        12 => tr("PTR (nome de um endereço)"),
        15 => tr("MX (correio)"),
        16 => tr("TXT (texto)"),
        28 => "AAAA (IPv6)".to_string(),
        33 => tr("SRV (serviço)"),
        other => fill("registro do tipo {0}", &[&other.to_string()]),
    }
}

/// Os nomes que o Windows (2000 e XP) guardou para não perguntar de novo.
fn cache() -> Vec<Entry> {
    let mut first = 0usize;
    if unsafe { DnsGetCacheDataTable(&mut first) } == 0 {
        return facts("", vec![line(CACHE, "Nomes guardados", tr("este Windows não informa"), "")]);
    }
    let mut out: Vec<Line> = Vec::new();
    while first != 0 && out.len() < 1000 {
        // Cada um: o próximo, o nome e o tipo. Os blocos são nossos, para devolver.
        let [next, name, kind] = unsafe { [0, 1, 2].map(|at| *(first as *const usize).add(at)) };
        let (kind, mut answer) = (kind as u16, 0usize);
        // Só o que está guardado: nada vai à rede.
        let status = unsafe { DnsQuery_W(name, kind, 0x10, 0, &mut answer, 0) };
        let (mut value, mut left) = (String::new(), 0);
        if status == 0 && answer != 0 {
            let own = unsafe { core::slice::from_raw_parts(answer as *const u32, 6) };
            left = own[4];
            let data = answer + 24;
            value = unsafe {
                match own[2] as u16 {
                    1 => dotted(*(data as *const u32)),
                    2 | 5 | 12 | 15 => from_wide(*(data as *const usize) as *const u16),
                    _ => String::new(),
                }
            };
        } else if status == 9003 {
            value = tr("Não existe");
        } else if status == 9701 {
            value = tr("Sem resposta desse tipo");
        }
        let lasting = if left > 0 { fill("vale por mais {0}", &[&span(left as u64)]) } else { String::new() };
        out.push((CACHE, unsafe { from_wide(name as *const u16) }, or(value, "—".to_string()), joined(&[record(kind), lasting])));
        unsafe {
            if answer != 0 {
                DnsRecordListFree(answer, 1);
            }
            DnsFree(name, 0);
            DnsFree(first, 0);
        }
        first = next;
    }
    out.sort_by_key(|l| l.1.to_lowercase());
    facts("", out)
}

/// O nome de cada endereço que o Windows (2000 e XP) guardou, sem perguntar à rede.
pub fn cached_names() -> Vec<(u32, String)> {
    let (mut first, mut out) = (0usize, Vec::new());
    unsafe { DnsGetCacheDataTable(&mut first) };
    while first != 0 {
        let [next, name, kind] = unsafe { [0, 1, 2].map(|at| *(first as *const usize).add(at)) };
        let mut answer = 0usize;
        if kind as u16 == 1 && unsafe { DnsQuery_W(name, 1, 0x10, 0, &mut answer, 0) } == 0 {
            // Uma lista de registros: o próximo, o nome e o tipo; o endereço vem depois de 24 bytes.
            let mut at = answer;
            while at != 0 && out.len() < 1000 {
                let own = unsafe { core::slice::from_raw_parts(at as *const u32, 7) };
                if own[2] as u16 == 1 {
                    out.push((own[6], unsafe { from_wide(name as *const u16) }));
                }
                at = own[0] as usize;
            }
        }
        unsafe {
            if answer != 0 {
                DnsRecordListFree(answer, 1);
            }
            DnsFree(name, 0);
            DnsFree(first, 0);
        }
        first = next;
    }
    out
}

/// As linhas que valem num arquivo de nomes: o endereço, cada nome e, no `lmhosts`, os
/// avisos que vêm depois de `#`.
fn names_in(content: &str, tagged: bool) -> Vec<Line> {
    let mut out = Vec::new();
    for text in content.lines() {
        let (bare, tags) = text.split_once('#').unwrap_or((text, ""));
        let mut words = bare.split_whitespace();
        if let Some(address) = words.next() {
            let blocked = ["0.0.0.0", "127.0.0.1", "::1", "::"].contains(&address);
            let detail = if tagged && !tags.is_empty() { format!("#{}", tags.trim()) } else if blocked { tr("aponta para esta máquina: na prática, bloqueado") } else { String::new() };
            out.extend(words.map(|name| (HOSTS, name.to_string(), address.to_string(), detail.clone())));
        }
    }
    out
}

fn files() -> Vec<Entry> {
    let folder = if windows().nt { format!("{}\\System32\\drivers\\etc", windows_folder()) } else { windows_folder() };
    let content = |name: &str| crate::config::read_file(&format!("{folder}\\{name}")).map(|bytes| from_page(&bytes));
    let list = match content("hosts") {
        Some(content) => {
            let list = names_in(&content, false);
            if list.is_empty() { vec![line(HOSTS, "Nomes fixados", tr("Nenhum"), tr("o arquivo só tem comentários"))] } else { list }
        }
        None => vec![line(HOSTS, "Nomes fixados", tr("Nenhum"), tr("o arquivo não existe"))],
    };
    let mut out = facts("", list);
    out.extend(facts(&tr("Nomes do Windows antigo (lmhosts)"), content("lmhosts").map_or(Vec::new(), |content| names_in(&content, true))));
    out
}

/// As portas que o Windows (do XP em diante) repassa a outro endereço.
fn ports() -> Vec<Entry> {
    let mut out = Vec::new();
    for (path, note) in [("v4tov4", "IPv4 → IPv4"), ("v4tov6", "IPv4 → IPv6"), ("v6tov4", "IPv6 → IPv4"), ("v6tov6", "IPv6 → IPv6")] {
        let all = local(&format!("{SERVICES}\\PortProxy\\{path}\\tcp")).map_or(Vec::new(), |key| key.values());
        out.extend(all.iter().map(|(from, to)| (PORTS, port_of(from), port_of(to), note.to_string())));
    }
    facts("", out)
}

/// "0.0.0.0/8080" como se escreve: "0.0.0.0:8080".
fn port_of(place: &str) -> String {
    match place.rsplit_once('/') {
        Some((address, port)) if address.contains(':') => format!("[{address}]:{port}"),
        Some((address, port)) => format!("{address}:{port}"),
        None => place.to_string(),
    }
}

// --- Protocolos ---------------------------------------------------------------------------

/// O protocolo, o sentido (se separa os dois) e, de cada linha, a posição no que o Windows devolve e o nome.
type Group = ((&'static str, &'static str), &'static [(usize, &'static str)]);

const IP: [Group; 2] = [
    (
        ("IP", "Recebimento"),
        &[(2, "Datagramas recebidos"), (8, "Entregues aos protocolos"), (3, "Erros de cabeçalho"), (4, "Erros de endereço"), (6, "Protocolo desconhecido"), (7, "Descartados"), (14, "Remontagens pedidas"), (15, "Remontagens feitas"), (16, "Remontagens falhas")],
    ),
    (
        ("IP", "Envio"),
        &[
            (9, "Datagramas pedidos para envio"),
            (5, "Encaminhados"),
            (11, "Descartados"),
            (10, "Descartados no roteamento"),
            (12, "Sem rota"),
            (17, "Fragmentados"),
            (19, "Fragmentos criados"),
            (18, "Falhas de fragmentação"),
            (20, "Interfaces conhecidas"),
            (21, "Endereços desta máquina"),
            (22, "Rotas conhecidas"),
            (1, "Saltos que um pacote aguenta (TTL)"),
            (13, "Segundos à espera dos fragmentos"),
        ],
    ),
];
const RESENT: &str = "Segmentos retransmitidos";
const OF_TCP: [Group; 1] = [(
    ("TCP", ""),
    &[
        (8, "Conexões estabelecidas agora"),
        (4, "Conexões abertas por nós (ativas)"),
        (5, "Conexões aceitas (passivas)"),
        (6, "Tentativas que falharam"),
        (7, "Conexões reiniciadas"),
        (9, "Segmentos recebidos"),
        (10, "Segmentos enviados"),
        (11, RESENT),
        (12, "Segmentos com erro"),
        (13, "Reinícios enviados (RST)"),
        (14, "Conexões na tabela"),
        (1, "Menor espera antes de repetir (ms)"),
        (2, "Maior espera antes de repetir (ms)"),
    ],
)];
const UDP: [Group; 1] = [(("UDP", ""), &[(0, "Datagramas recebidos"), (3, "Datagramas enviados"), (1, "Recebidos sem porta aberta"), (2, "Recebidos com erro"), (4, "Portas em escuta")])];
const ICMP: [Group; 2] = [
    (
        ("ICMP", "Recebimento"),
        &[(7, "Pedidos de eco (ping)"), (8, "Respostas de eco"), (2, "Destino inalcançável"), (3, "Tempo esgotado no caminho"), (6, "Avisos de rota melhor"), (0, "Mensagens"), (1, "Mensagens com erro")],
    ),
    (
        ("ICMP", "Envio"),
        &[(20, "Pedidos de eco (ping)"), (21, "Respostas de eco"), (15, "Destino inalcançável"), (16, "Tempo esgotado no caminho"), (19, "Avisos de rota melhor"), (13, "Mensagens"), (14, "Mensagens com erro")],
    ),
];

/// Os contadores de cada protocolo, desde que o Windows ligou.
pub fn protocols() -> Vec<Entry> {
    let mut out = Vec::new();
    let mut add = |call: unsafe fn(*mut u32) -> u32, groups: &[Group]| {
        let mut data = [0u32; 32];
        if unsafe { call(data.as_mut_ptr()) } == 0 {
            for ((protocol, way), rows) in groups {
                let title = if way.is_empty() { protocol.to_string() } else { format!("{protocol} — {}", tr(way)) };
                out.extend(facts(&title, rows.iter().map(|(at, name)| {
                    // De quantos se mandou, quantos se repetiram: é a medida de uma rede ruim.
                    let share = if *name == RESENT && data[10] > 0 { fill("{0} dos enviados", &[&percent(crate::sys::permille(data[11] as u64, data[10] as u64 + data[11] as u64))]) } else { String::new() };
                    line(PROTOCOLS, name, thousands(data[*at] as u64), share)
                }).collect()));
            }
        }
    };
    add(GetIpStatistics, &IP);
    add(GetTcpStatistics, &OF_TCP);
    add(GetUdpStatistics, &UDP);
    add(GetIcmpStatistics, &ICMP);
    if out.is_empty() {
        out.extend(facts("", vec![line(PROTOCOLS, "Contadores dos protocolos", tr("este Windows não informa"), "")]));
    }
    out
}

/// O que alguém mudou à mão no registro: sem o valor, vale o do Windows.
fn tcp() -> Vec<Entry> {
    let sure = "1 = sim";
    let nt: [(&str, &str, &str); 12] = [
        ("DefaultTTL", "Saltos que um pacote aguenta (TTL)", ""),
        ("TcpWindowSize", "Janela de recebimento", "bytes"),
        ("TcpTimedWaitDelay", "Segundos até liberar uma porta fechada", ""),
        ("MaxUserPort", "Última porta para conexões daqui", ""),
        ("TcpNumConnections", "Máximo de conexões", ""),
        ("KeepAliveTime", "Tempo até conferir uma conexão parada", "em milissegundos"),
        ("TcpMaxDataRetransmissions", "Repetições antes de desistir", ""),
        ("EnablePMTUDiscovery", "Descobre o maior pacote do caminho", sure),
        ("Tcp1323Opts", "Janelas grandes e hora nos pacotes", ""),
        ("SackOpts", "Confirmação seletiva (SACK)", sure),
        ("IPEnableRouter", "Encaminha pacotes entre as placas", sure),
        ("SynAttackProtect", "Proteção contra avalanche de conexões", ""),
    ];
    let old: [(&str, &str, &str); 9] = [
        ("DefaultTTL", "Saltos que um pacote aguenta (TTL)", ""),
        ("DefaultRcvWindow", "Janela de recebimento", "bytes"),
        ("MaxConnections", "Máximo de conexões", ""),
        ("KeepAliveTime", "Tempo até conferir uma conexão parada", "em milissegundos"),
        ("MaxDataRetries", "Repetições antes de desistir", ""),
        ("PMTUDiscovery", "Descobre o maior pacote do caminho", sure),
        ("Tcp1323Opts", "Janelas grandes e hora nos pacotes", ""),
        ("SackOpts", "Confirmação seletiva (SACK)", sure),
        ("EnableRouting", "Encaminha pacotes entre as placas", sure),
    ];
    let (path, list) = if windows().nt { (format!("{SERVICES}\\Tcpip\\Parameters"), &nt[..]) } else { (format!("{SERVICES}\\VxD\\MSTCP"), &old[..]) };
    let key = local(&path);
    let search = line(TCP, "Finais tentados nos nomes curtos", of(&key, "SearchList"), "");
    let lines = facts(&tr("Mudado no registro"), list.iter().map(|(name, item, detail)| line(TCP, item, of(&key, name), if detail.is_empty() { String::new() } else { tr(detail) })).chain([search]).collect());
    if lines.is_empty() { facts("", vec![line(TCP, "Mudado no registro", tr("Nada"), tr("valem os ajustes do próprio Windows"))]) } else { lines }
}

/// Os clientes, serviços e protocolos instalados.
fn components() -> Vec<Entry> {
    let mut out: Vec<Line> = Vec::new();
    let mut add = |kind: &str, name: String, detail: String| {
        if !name.is_empty() && !out.iter().any(|l| l.1 == name) {
            out.push((PARTS, name, tr(kind), detail));
        }
    };
    if windows().nt {
        for (class, kind) in [("{4D36E973-E325-11CE-BFC1-08002BE10318}", "Cliente"), ("{4D36E974-E325-11CE-BFC1-08002BE10318}", "Serviço"), ("{4D36E975-E325-11CE-BFC1-08002BE10318}", "Protocolo")] {
            let path = format!("System\\CurrentControlSet\\Control\\Network\\{class}");
            for one in local(&path).map_or(Vec::new(), |key| key.keys()) {
                let key = local(&format!("{path}\\{one}"));
                add(kind, of(&key, "Description"), of(&key, "ComponentId"));
            }
        }
    } else {
        for name in local("Enum\\Network").map_or(Vec::new(), |key| key.keys()) {
            for one in local(&format!("Enum\\Network\\{name}")).map_or(Vec::new(), |key| key.keys()) {
                let key = local(&format!("Enum\\Network\\{name}\\{one}"));
                let kind = match of(&key, "Class").to_lowercase().as_str() {
                    "netclient" => "Cliente",
                    "netservice" => "Serviço",
                    _ => "Protocolo",
                };
                add(kind, of(&key, "DeviceDesc"), name.clone());
            }
        }
    }
    facts("", out)
}

/// Quem leva o tráfego dos programas, nos Windows com o Winsock 2 (do 98 e do NT 4 em
/// diante). Um programa pode se pôr no meio: antivírus, e também o que não presta.
fn library() -> Vec<Entry> {
    const ROW: usize = 628;
    let mut out: Vec<Line> = Vec::new();
    let mut about = [0u8; 512];
    unsafe {
        if WSAStartup(0x0101, about.as_mut_ptr()) != 0 {
            return Vec::new();
        }
        let (mut size, mut error) = (0, 0);
        WSCEnumProtocols(0, core::ptr::null_mut(), &mut size, &mut error);
        let mut list = vec![0u32; size as usize / 4 + 1];
        let count = WSCEnumProtocols(0, list.as_mut_ptr(), &mut size, &mut error);
        for row in list.chunks_exact(ROW / 4).take(count.max(0) as usize) {
            let (mut path, mut length) = ([0u16; 261], 260);
            WSCGetProviderPath(row[5..].as_ptr(), path.as_mut_ptr(), &mut length, &mut error);
            let name = from_wide(row[29..].as_ptr() as *const u16);
            let detail = if row[10] == 1 { "fala direto com o Windows" } else { "um programa no meio do caminho: o tráfego dos outros passa por ele" };
            if !out.iter().any(|l| l.1 == name) {
                out.push((LIBRARY, name, or(from_wide(path.as_ptr()), "—".to_string()), tr(detail)));
            }
        }
        WSACleanup();
    }
    facts("", out)
}

/// O firewall do Windows, que existe do XP com o SP2 em diante: o estado e as exceções
/// de cada perfil.
fn firewall() -> Vec<Entry> {
    let mut out = Vec::new();
    for (profile, name) in [("StandardProfile", "Fora do domínio"), ("DomainProfile", "No domínio")] {
        let path = format!("{SERVICES}\\SharedAccess\\Parameters\\FirewallPolicy\\{profile}");
        let Some(key) = local(&path) else { continue };
        let Some(on) = key.number("EnableFirewall") else { continue };
        let mut lines = vec![line(FIREWALL, "Estado", tr(if on != 0 { "Ligado" } else { "Desligado" }), "")];
        lines.push(line(FIREWALL, "Aceita exceções", yes_no(key.number("DoNotAllowExceptions") != Some(1)), ""));
        for list in ["AuthorizedApplications", "GloballyOpenPorts"] {
            let all = local(&format!("{path}\\{list}\\List")).map_or(Vec::new(), |key| key.values());
            lines.extend(all.iter().filter_map(|(place, value)| exception(place, value)));
        }
        out.extend(facts(&tr(name), lines));
    }
    out
}

/// Uma exceção do firewall: "C:\x.exe" = "C:\x.exe:*:Enabled:Nome", ou
/// "139:TCP" = "139:TCP:LocalSubNet:Enabled:@xpsp2res.dll,-22004".
fn exception(place: &str, value: &str) -> Option<Line> {
    let rest = value.get(place.len()..)?.strip_prefix(':')?;
    let mut parts = rest.splitn(3, ':');
    let (scope, state, name) = (parts.next()?, parts.next()?, parts.next().unwrap_or(""));
    let scope = match scope {
        "*" => tr("de qualquer lugar"),
        "LocalSubNet" => tr("só da rede local"),
        other => other.to_string(),
    };
    let title = if name.is_empty() || name.starts_with('@') { crate::config::name_of(place) } else { name };
    let on = if state.eq_ignore_ascii_case("Enabled") { "Liberado" } else { "Desligado" };
    Some((FIREWALL, title.to_string(), tr(on), joined(&[scope, place.to_string()])))
}

// --- Compartilhamentos -----------------------------------------------------------------------

fn share_kind(kind: u32, name: &str) -> String {
    tr(match (kind & 0xFF, kind & 0x8000_0000 != 0 || name.ends_with('$')) {
        (0, true) => "pasta, escondida: feita pelo Windows ou de propósito",
        (0, false) => "pasta",
        (1, _) => "impressora",
        (2, _) => "dispositivo",
        _ => "comunicação entre programas",
    })
}

/// Uma das listas da rede do NT: cada linha tem `words` palavras, e as que são textos
/// apontam para dentro do bloco, que é devolvido no fim.
unsafe fn listed(words: usize, call: impl Fn(*mut usize, *mut u32, *mut u32) -> u32, mut each: impl FnMut(&[usize])) -> bool {
    let (mut block, mut read, mut total) = (0usize, 0, 0);
    let status = call(&mut block, &mut read, &mut total);
    let good = status == 0 || status == 234;
    if block != 0 {
        unsafe {
            if good {
                core::slice::from_raw_parts(block as *const usize, read as usize * words).chunks_exact(words).for_each(&mut each);
            }
            NetApiBufferFree(block);
        }
    }
    good
}

fn wide_text(at: usize) -> String {
    if at == 0 { String::new() } else { unsafe { from_wide(at as *const u16) } }
}

fn page_text(at: u32) -> String {
    if at == 0 { String::new() } else { unsafe { from_page_pointer(at as usize as *const u8) } }
}

fn session(client: String, user: String, seconds: u32, idle: u32) -> Line {
    (SHARES, client, user, fill("há {0}, parada há {1}", &[&span(seconds as u64), &span(idle as u64)]))
}

fn locks(count: u32) -> String {
    if count > 0 { fill("{0} travas", &[&count.to_string()]) } else { String::new() }
}

/// As listas do NT: o que se oferece (`None` se ele não conta), quem está ligado e o que
/// está aberto.
fn shares_nt() -> (Option<Vec<Line>>, [Vec<Line>; 2]) {
    let (mut offers, mut people, mut files) = (Vec::new(), Vec::new(), Vec::new());
    let none = |value: String| or(value, "—".to_string());
    unsafe {
        // O nível 2 (pasta e uso) pede administrador; o 1, não.
        let full = listed(8, |to, read, total| NetShareEnum(0, 2, to, u32::MAX, read, total, 0), |row| {
            let name = wide_text(row[0]);
            let used = if row[5] > 0 { fill("em uso por {0}", &[&row[5].to_string()]) } else { String::new() };
            let detail = joined(&[share_kind(row[1] as u32, &name), wide_text(row[2]), used]);
            offers.push((SHARES, name, none(wide_text(row[6])), detail));
        });
        let some = full || listed(3, |to, read, total| NetShareEnum(0, 1, to, u32::MAX, read, total, 0), |row| {
                let name = wide_text(row[0]);
                let detail = joined(&[share_kind(row[1] as u32, &name), wide_text(row[2])]);
                offers.push((SHARES, name, "—".to_string(), detail));
            });
        listed(4, |to, read, total| NetSessionEnum(0, 0, 0, 10, to, u32::MAX, read, total, 0), |row| people.push(session(wide_text(row[0]), none(wide_text(row[1])), row[2] as u32, row[3] as u32)));
        listed(5, |to, read, total| NetFileEnum(0, 0, 0, 3, to, u32::MAX, read, total, 0), |row| files.push((SHARES, wide_text(row[3]), none(wide_text(row[4])), locks(row[2] as u32))));
        (some.then_some(offers), [people, files])
    }
}

/// Um compartilhamento do 95, 98 e Me (`share_info_50`, 42 bytes sem folga). As senhas
/// que vêm no fim não são lidas.
fn old_share(row: &[u8], text: impl Fn(u32) -> String) -> Line {
    let (name, flags) = (from_page(&row[..13]), u16_at(row, 14));
    let access = match flags & 3 {
        1 => "só leitura",
        2 => "acesso total",
        3 => "acesso conforme a senha",
        _ => "",
    };
    let hidden = share_kind(row[13] as u32 | if flags & 0x200 != 0 { 0x8000_0000 } else { 0 }, &name);
    let detail = joined(&[hidden, if access.is_empty() { String::new() } else { tr(access) }, text(u32_at(row, 16))]);
    (SHARES, name, or(text(u32_at(row, 20)), "—".to_string()), detail)
}

fn shares_old() -> (Option<Vec<Line>>, [Vec<Line>; 2]) {
    let list = |size: usize, call: &dyn Fn(*mut u8, u32, *mut u16, *mut u16) -> u32, each: &dyn Fn(&[u8]) -> Line| {
        let (mut data, mut read, mut total) = (vec![0u8; 32 << 10], 0u16, 0u16);
        let status = call(data.as_mut_ptr(), data.len() as u32, &mut read, &mut total);
        (status == 0 || status == 234).then(|| data.chunks_exact(size).take(read as usize).map(each).collect::<Vec<Line>>())
    };
    let none = |value: String| or(value, "—".to_string());
    unsafe {
        let offers = list(42, &|to, room, read, total| svrapi::NetShareEnum(0, 50, to, room, read, total), &|row| old_share(row, page_text));
        let people = list(26, &|to, room, read, total| svrapi::NetSessionEnum(0, 50, to, room, read, total), &|row| session(page_text(u32_at(row, 0)), none(page_text(u32_at(row, 4))), u32_at(row, 16), u32_at(row, 20)));
        let files = list(20, &|to, room, read, total| svrapi::NetFileEnum(0, 0, 50, to, room, read, total), &|row| (SHARES, page_text(u32_at(row, 8)), none(page_text(u32_at(row, 12))), locks(u16_at(row, 6) as u32)));
        (offers, [people.unwrap_or_default(), files.unwrap_or_default()])
    }
}

/// Um arquivo daqui que outro computador mantém aberto.
#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub id: u32,
    pub path: String,
    pub user: String,
    /// Leitura (1), gravação (2) e criação (4).
    pub rights: u32,
    pub locks: u32,
}

pub fn remote_files() -> Vec<Remote> {
    let mut out = Vec::new();
    unsafe {
        if windows().nt {
            listed(5, |to, read, total| NetFileEnum(0, 0, 0, 3, to, u32::MAX, read, total, 0), |row| out.push(Remote { id: row[0] as u32, path: wide_text(row[3]), user: wide_text(row[4]), rights: row[1] as u32, locks: row[2] as u32 }));
        } else {
            let (mut data, mut read, mut total) = (vec![0u8; 32 << 10], 0u16, 0u16);
            let status = svrapi::NetFileEnum(0, 0, 50, data.as_mut_ptr(), data.len() as u32, &mut read, &mut total);
            if status == 0 || status == 234 {
                out.extend(data.chunks_exact(20).take(read as usize).map(|row| Remote { id: u32_at(row, 0), path: page_text(u32_at(row, 8)), user: page_text(u32_at(row, 12)), rights: u16_at(row, 4) as u32, locks: u16_at(row, 6) as u32 }));
            }
        }
    }
    // Os canos também passam por aqui, e não são arquivos.
    out.retain(|file| file.path.as_bytes().get(1) == Some(&b':'));
    out
}

/// Fecha o arquivo que outro computador mantém aberto, se ainda é o mesmo.
pub fn close_remote(id: u32, path: &str) -> bool {
    remote_files().iter().any(|file| file.id == id && file.path == path) && unsafe { if windows().nt { NetFileClose(0, id) } else { svrapi::NetFileClose2(0, id) } } == 0
}

/// As pastas e impressoras de outras máquinas em uso aqui.
fn drives() -> Vec<Line> {
    let (mut list, mut out) = (0, Vec::new());
    unsafe {
        if WNetOpenEnumA(1, 0, 0, 0, &mut list) != 0 {
            return out;
        }
        let mut data = vec![0u32; 4096];
        for _ in 0..32 {
            let (mut count, mut size) = (u32::MAX, data.len() as u32 * 4);
            if WNetEnumResourceA(list, &mut count, data.as_mut_ptr(), &mut size) != 0 {
                break;
            }
            for row in data.chunks_exact(8).take(count as usize) {
                let near = or(page_text(row[4]), tr("sem letra"));
                let kind = tr(if row[1] == 2 { "impressora" } else { "pasta" });
                out.push((SHARES, near, page_text(row[5]), joined(&[kind, page_text(row[7]), page_text(row[6])])));
            }
        }
        WNetCloseEnum(list);
    }
    out
}

fn shares() -> Vec<Entry> {
    let (offers, [people, files]) = if windows().nt { shares_nt() } else { shares_old() };
    let offers = match offers {
        None => vec![line(SHARES, "Pastas e impressoras", tr("não informado"), tr("o compartilhamento de arquivos e impressoras não está ativo"))],
        Some(offers) if offers.is_empty() => vec![line(SHARES, "Pastas e impressoras", tr("Nenhuma"), "")],
        Some(offers) => offers,
    };
    let mut out = facts(&tr("O que este computador oferece"), offers);
    out.extend(facts(&tr("Quem está ligado aqui"), people));
    out.extend(facts(&tr("Arquivos abertos daqui"), files));
    out.extend(facts(&tr("Unidades de rede"), drives()));
    out
}

// --- VPN e discagem ------------------------------------------------------------------------------

fn dial(state: u32) -> &'static str {
    match state {
        0 | 1 => "Abrindo",
        2..=4 => "Conectando",
        5..=13 => "Identificando-se",
        14..=16 => "Identificada",
        0x2000 => "Conectada",
        0x2001 => "Desconectada",
        _ => "Em andamento",
    }
}

fn device(kind: &str) -> String {
    match kind.to_lowercase().as_str() {
        "vpn" => "VPN".to_string(),
        "modem" => "Modem".to_string(),
        "isdn" => "ISDN".to_string(),
        "pppoe" => tr("Banda larga (PPPoE)"),
        _ => kind.to_string(),
    }
}

/// O começo de uma estrutura do RAS: o tamanho dela, que diz a versão. Estas são as do
/// 95, que os seguintes ainda aceitam.
fn sized(bytes: usize, count: usize) -> Vec<u32> {
    let mut data = vec![0u32; bytes / 4 * count];
    data[0] = bytes as u32;
    data
}

fn bytes_of(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

pub fn remote() -> Vec<Entry> {
    const CALL: usize = 412;
    const ENTRY: usize = 264;
    let (mut out, mut on) = (Vec::new(), Vec::new());
    let (mut list, mut count) = (sized(CALL, 16), 0);
    let mut size = list.len() as u32 * 4;
    let known = unsafe { RasEnumConnectionsA(list.as_mut_ptr(), &mut size, &mut count) };
    if known == 120 {
        return facts("", vec![line(REMOTE, "Conexões guardadas", tr("Nenhuma"), tr("o acesso à rede dial-up não está instalado"))]);
    }
    let list = bytes_of(&list);
    for call in list.chunks_exact(CALL).take(if known == 0 { count as usize } else { 0 }) {
        let handle = u32_at(call, 4) as H;
        let name = from_page(&call[8..265]);
        let mut lines = vec![line(REMOTE, "Tipo", device(&from_page(&call[265..282])), from_page(&call[282..411]))];
        let mut status = sized(160, 1);
        if unsafe { RasGetConnectStatusA(handle, status.as_mut_ptr()) } == 0 {
            let error = if status[2] != 0 { fill("erro {0}", &[&status[2].to_string()]) } else { String::new() };
            lines.insert(0, line(REMOTE, "Estado", tr(dial(status[1])), error));
        }
        let (mut ip, mut room) = (sized(40, 1), 40);
        if unsafe { RasGetProjectionInfoA(handle, 0x8021, ip.as_mut_ptr(), &mut room) } == 0 {
            let ip = bytes_of(&ip);
            lines.push(line(REMOTE, "Endereço daqui", from_page(&ip[8..24]), ""));
            lines.push(line(REMOTE, "Servidor", from_page(&ip[24..40]), ""));
        }
        let mut stats = sized(60, 1);
        if unsafe { RasGetConnectionStatistics(handle, stats.as_mut_ptr()) } == 0 {
            let frames = |count: u32| fill("{0} quadros", &[&thousands(count as u64)]);
            lines.push(line(REMOTE, "Conectada há", span(stats[14] as u64 / 1000), ""));
            lines.push(line(REMOTE, "Recebido", size_of(stats[2]), frames(stats[4])));
            lines.push(line(REMOTE, "Enviado", size_of(stats[1]), frames(stats[3])));
            lines.push(line(REMOTE, "Erros", thousands(stats[5..11].iter().map(|count| *count as u64).sum()), ""));
            lines.push(line(REMOTE, "Compressão", format!("{} %", stats[11]), fill("{0} % no envio", &[&stats[12].to_string()])));
            lines.push(line(REMOTE, "Velocidade", speed(stats[13]), ""));
        }
        out.extend(facts(&name, lines));
        on.push(name);
    }
    let (mut list, mut count) = (sized(ENTRY, 64), 0);
    let mut size = list.len() as u32 * 4;
    let mut saved = Vec::new();
    if unsafe { RasEnumEntriesA(0, 0, list.as_mut_ptr(), &mut size, &mut count) } == 0 {
        for entry in bytes_of(&list).chunks_exact(ENTRY).take(count as usize) {
            let name = from_page(&entry[4..261]);
            let state = tr(if on.contains(&name) { "Conectada" } else { "Desconectada" });
            saved.push((REMOTE, name, state, String::new()));
        }
    }
    if saved.is_empty() && on.is_empty() {
        saved.push(line(REMOTE, "Conexões guardadas", tr("Nenhuma"), ""));
    }
    out.extend(facts("", saved));
    out
}

fn size_of(bytes: u32) -> String {
    size(bytes as u64)
}

// --- Contadores e falhas -----------------------------------------------------------------------------

/// Os contadores de rede do 95, 98 e Me: quem os mantém e o nome que o próprio Windows
/// lhes dá, no idioma dele.
pub fn tally() -> Vec<(String, String, Counter)> {
    let mut out = Vec::new();
    if windows().nt {
        return out;
    }
    let root = "System\\CurrentControlSet\\Control\\PerfStats\\Enum";
    for owner in local(root).map_or(Vec::new(), |key| key.keys()) {
        // O processador, a memória e os discos não são daqui.
        if ["KERNEL", "VMM", "VCACHE", "VFAT", "VOLUMETRACK", "CDFS"].iter().any(|other| owner.eq_ignore_ascii_case(other)) {
            continue;
        }
        let place = format!("{root}\\{owner}");
        let title = or(of(&local(&place), "Name"), owner.clone());
        for one in local(&place).map_or(Vec::new(), |key| key.keys()) {
            let name = or(of(&local(&format!("{place}\\{one}")), "Name"), one.clone());
            let full = format!("{owner}\\{one}");
            out.extend(Counter::start(&full, &full).map(|counter| (title.clone(), name, counter)));
        }
    }
    out
}

fn faults() -> Vec<Entry> {
    const DHCP: &[u8] = b"Dhcp";
    let kinds: [(&str, &[u8], &[u32], &str); 7] = [
        ("Endereço IP repetido na rede", b"Tcpip", &[4198, 4199], "Nenhum"),
        ("Limite de conexões simultâneas atingido", b"Tcpip", &[4226], "Nenhuma vez"),
        ("Endereço não obtido do DHCP", DHCP, &[1001, 1003, 1006, 1007], "Nenhuma vez"),
        ("Endereço recusado ou perdido no DHCP", DHCP, &[1000, 1002, 1005], "Nenhuma vez"),
        ("Nome de computador repetido na rede", b"NetBT", &[4319, 4321], "Nenhum"),
        ("Cabo solto ou rede caída", b"Tcpip", &[4202], "Nenhuma vez"),
        ("Conexões discadas que falharam", b"RemoteAccess", &[20050, 20073, 20077, 20078], "Nenhuma"),
    ];
    let wanted: Vec<(&[u8], &[u32])> = kinds.iter().map(|(_, source, ids, _)| (*source, *ids)).collect();
    let Some((since, found)) = crate::hardware::count_events(&wanted) else {
        return if windows().nt { Vec::new() } else { facts("", vec![line(FAULTS, "Registro de eventos", tr("este Windows não informa"), "")]) };
    };
    let when = |time: u32| moment((time as u64 + 11_644_473_600) * 10_000_000);
    let lines = kinds.iter().zip(found).map(|((name, _, _, none), (total, last))| {
        if total == 0 {
            line(FAULTS, name, tr(none), fill("o registro do Windows vem desde {0}", &[&when(since)]))
        } else {
            line(FAULTS, name, thousands(total as u64), fill("o último em {0}; o registro do Windows vem desde {1}", &[&when(last), &when(since)]))
        }
    });
    facts("", lines.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arquivos_de_nomes() {
        let list = names_in("# comentário\r\n127.0.0.1 localhost casa # nota\r\n\r\n10.0.0.5\tservidor\r\n", false);
        assert_eq!(list.iter().map(|l| (l.1.as_str(), l.2.as_str())).collect::<Vec<_>>(), [("localhost", "127.0.0.1"), ("casa", "127.0.0.1"), ("servidor", "10.0.0.5")]);
        let list = names_in("10.0.0.6 PDC #PRE #DOM:CASA\n#INCLUDE \\\\x\\y", true);
        assert_eq!((list.len(), list[0].3.as_str()), (1, "#PRE #DOM:CASA"));
    }

    #[test]
    fn portas_redirecionadas() {
        assert_eq!([port_of("0.0.0.0/8080"), port_of("::1/80"), port_of("x")], ["0.0.0.0:8080", "[::1]:80", "x"]);
    }

    #[test]
    fn excecoes_do_firewall() {
        let l = exception("C:\\Jogo\\x.exe", "C:\\Jogo\\x.exe:*:Enabled:Jogo: o melhor").unwrap();
        assert_eq!((l.1.as_str(), l.2.as_str(), l.3.as_str()), ("Jogo: o melhor", "Liberado", "de qualquer lugar · C:\\Jogo\\x.exe"));
        let l = exception("139:TCP", "139:TCP:LocalSubNet:Disabled:@xpsp2res.dll,-22004").unwrap();
        assert_eq!((l.1.as_str(), l.2.as_str()), ("139:TCP", "Desligado"));
        assert!(exception("abc", "ab").is_none());
    }

    #[test]
    fn compartilhamento_do_95() {
        let mut row = vec![0u8; 42];
        row[..4].copy_from_slice(b"JOGO");
        (row[14], row[16], row[20]) = (1, 7, 9);
        let l = old_share(&row, |at| format!("<{at}>"));
        assert_eq!((l.1.as_str(), l.2.as_str(), l.3.as_str()), ("JOGO", "<9>", "pasta · só leitura · <7>"));
        assert_eq!([share_kind(0x8000_0000, "C$"), share_kind(1, "HP")], ["pasta, escondida: feita pelo Windows ou de propósito", "impressora"]);
    }
}
