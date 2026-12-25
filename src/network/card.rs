//! A placa em si: o driver, o enlace negociado, os contadores que ela mantém, os trabalhos
//! que faz no lugar do processador, a conexão com a placa-mãe e os itens ligados a ela.

use std::collections::HashMap;

use super::{BINDINGS, CARD, COUNTERS, Entry, INTERFACE, LINK, Line, SETTINGS, facts, line, yes_no};
use crate::disks::Node;
use crate::nic::{Block, Nic};
use crate::wmi;

const NETWORK: &str = r"root\StandardCimv2";

fn lines(block: &Block) -> Vec<Line> {
    let mut out: Vec<Line> = block
        .rows
        .iter()
        .map(|(item, value)| {
            // "valor  (observação)": a observação tem a coluna dela.
            let (value, detail) = value.split_once("  (").map_or((value.as_str(), ""), |(value, detail)| (value, detail.trim_end().trim_end_matches(')')));
            line(item, value, detail)
        })
        .collect();
    if !block.missing.is_empty() {
        out.push(line("O que este driver não informa", block.missing.len(), block.missing.join(" · ")));
    }
    out
}

fn blocks(found: &[Block], wanted: &[(&'static str, &'static str)]) -> Vec<Entry> {
    wanted.iter().flat_map(|(title, subject)| found.iter().filter(move |block| block.title == *title).flat_map(|block| facts(subject, "", lines(block)))).collect()
}

/// O que a placa responde na hora: o enlace e os contadores.
pub fn counters(guid: &str) -> Vec<Entry> {
    blocks(&Nic::live(guid), &[("Enlace negociado", LINK), ("Contadores da placa", COUNTERS)])
}

/// Como mostrar uma propriedade do WMI.
enum How {
    Text,
    /// Um número que pode não existir: nesse caso vem com todos os bits ligados.
    Number,
    Flag,
    /// Um número de uma lista: o primeiro vale 0, e "" não aparece.
    Pick(&'static [&'static str]),
}

use How::{Flag, Number, Pick, Text};

/// Recurso que a placa pode não ter: nesse caso a linha não aparece.
const POWER: &[&str] = &["", "Não", "Sim", "Inativo"];
const SUM: &[&str] = &["Não", "Só no envio", "Só no recebimento", "No envio e no recebimento"];
const MISSED: &[&str] = &["", "desligado nas configurações do driver", "um filtro de rede instalado não deixa", "um driver antigo no caminho não deixa", "o computador encaminha pacotes", "desligado no Windows inteiro"];
const VIRTUAL: &[&str] = &["", "Aceito", "Falta suporte da placa-mãe (ACS)", "Falta o driver próprio", "Faltam recursos no barramento", "Falta a proteção de memória (IOMMU)", "Falta espaço de endereços", "O Windows não permite"];

/// A classe, a parte da ficha e cada propriedade: o nome, o que dizer dela e como.
type Class = (&'static str, &'static str, &'static [(&'static str, &'static str, &'static str, How)]);

const CLASSES: &[Class] = &[
    (
        "MSFT_NetAdapterPowerManagementSettingData",
        "Energia",
        &[
            ("AllowComputerToTurnOffDevice", "O Windows pode desligá-la para economizar", "", Pick(POWER)),
            ("WakeOnMagicPacket", "Acorda o computador com um pacote próprio", "Wake on LAN", Pick(POWER)),
            ("WakeOnPattern", "Acorda o computador com pacotes esperados", "", Pick(POWER)),
            ("SelectiveSuspend", "Descansa quando não há tráfego", "", Pick(POWER)),
            ("DeviceSleepOnDisconnect", "Dorme sem cabo ou rede", "", Pick(POWER)),
            ("ArpOffload", "Responde a vizinhos com o computador dormindo", "ARP", Pick(POWER)),
            ("NSOffload", "Responde a vizinhos IPv6 com o computador dormindo", "NS", Pick(POWER)),
            ("RsnRekeyOffload", "Troca as chaves do Wi-Fi com o computador dormindo", "", Pick(POWER)),
            ("D0PacketCoalescing", "Junta os pacotes de difusão antes de avisar", "", Pick(POWER)),
        ],
    ),
    (
        "MSFT_NetAdapterChecksumOffloadSettingData",
        "Trabalho que ela faz pelo processador",
        &[
            ("IpIPv4Enabled", "Soma de verificação do IPv4", "", Pick(SUM)),
            ("TcpIPv4Enabled", "Soma de verificação do TCP em IPv4", "", Pick(SUM)),
            ("TcpIPv6Enabled", "Soma de verificação do TCP em IPv6", "", Pick(SUM)),
            ("UdpIPv4Enabled", "Soma de verificação do UDP em IPv4", "", Pick(SUM)),
            ("UdpIPv6Enabled", "Soma de verificação do UDP em IPv6", "", Pick(SUM)),
        ],
    ),
    (
        "MSFT_NetAdapterLsoSettingData",
        "Trabalho que ela faz pelo processador",
        &[
            ("IPv4Enabled", "Corta os envios grandes em IPv4 (LSO)", "", Flag),
            ("IPv6Enabled", "Corta os envios grandes em IPv6 (LSO)", "", Flag),
            ("V1IPv4Enabled", "Corta os envios grandes, versão 1", "", Flag),
        ],
    ),
    (
        "MSFT_NetAdapterUsoSettingData",
        "Trabalho que ela faz pelo processador",
        &[("IPv4Enabled", "Corta os envios grandes de UDP em IPv4 (USO)", "", Flag), ("IPv6Enabled", "Corta os envios grandes de UDP em IPv6 (USO)", "", Flag)],
    ),
    (
        "MSFT_NetAdapterIPsecOffloadV2SettingData",
        "Trabalho que ela faz pelo processador",
        &[("Enabled", "Cifra o IPsec", "", Flag)],
    ),
    (
        "MSFT_NetAdapterEncapsulatedPacketTaskOffloadSettingData",
        "Trabalho que ela faz pelo processador",
        &[("EncapsulatedPacketTaskOffloadEnabled", "Trata pacotes dentro de outros", "das redes virtuais: VXLAN e NVGRE", Flag)],
    ),
    (
        "MSFT_NetAdapterQosSettingData",
        "Trabalho que ela faz pelo processador",
        &[("Enabled", "Separa o tráfego por prioridade", "DCB: combinada com o comutador", Flag)],
    ),
    (
        "MSFT_NetAdapterHardwareInfoSettingData",
        "Dispositivo",
        &[
            ("SlotNumber", "Encaixe", "o número que a placa-mãe dá a ele", Number),
            ("PciDeviceLabelString", "Nome dela na placa-mãe", "", Text),
            ("NumaNode", "Nó de memória (NUMA)", "o processador mais perto dela", Number),
            ("MsiXEnabled", "Avisa cada núcleo em separado (MSI-X)", "", Flag),
        ],
    ),
    (
        "MSFT_NetAdapterRscSettingData",
        "Trabalho que ela faz pelo processador",
        &[
            ("IPv4OperationalState", "Junta os recebimentos em IPv4 (RSC)", "IPv4FailureReason", Flag),
            ("IPv6OperationalState", "Junta os recebimentos em IPv6 (RSC)", "IPv6FailureReason", Flag),
        ],
    ),
    (
        "MSFT_NetAdapterRssSettingData",
        "Divisão entre os núcleos (RSS)",
        &[
            ("Enabled", "Ligada", "o recebimento é repartido entre os núcleos do processador", Flag),
            ("NumberOfReceiveQueues", "Filas de recebimento", "", Text),
            ("MaxProcessors", "Núcleos que pode usar", "", Text),
            ("BaseProcessorNumber", "Primeiro núcleo", "", Text),
            ("MaxProcessorNumber", "Último núcleo", "", Text),
            ("Profile", "Como escolhe os núcleos", "", Pick(&["", "O mais próximo", "O mais próximo, fixo", "Por nó de memória", "Por nó de memória, fixo", "Os menos possíveis"])),
            ("NumberOfInterruptMessages", "Interrupções próprias", "", Text),
        ],
    ),
    (
        "MSFT_NetAdapterVmqSettingData",
        "Máquinas virtuais",
        &[
            ("Enabled", "Filas por máquina virtual (VMQ)", "", Flag),
            ("NumberOfReceiveQueues", "Quantas filas", "", Text),
            ("AnyVlanSupported", "Aceita qualquer VLAN", "", Flag),
        ],
    ),
    (
        "MSFT_NetAdapterSriovSettingData",
        "Máquinas virtuais",
        &[
            ("Enabled", "Placa repartida entre máquinas (SR-IOV)", "", Flag),
            ("SriovSupport", "Suporte a SR-IOV", "", Pick(VIRTUAL)),
            ("NumVFs", "Partes em que se divide", "", Text),
            ("NumAllocatedVFs", "Partes em uso", "", Text),
        ],
    ),
    (
        "MSFT_NetAdapterRdmaSettingData",
        "Acesso direto à memória (RDMA)",
        &[
            ("Enabled", "Ligado", "copia entre computadores sem passar pelo processador", Flag),
            ("MaxQueuePairCount", "Máximo de conexões", "", Text),
        ],
    ),
];

type Object = Vec<(String, String)>;

fn get<'a>(object: &'a Object, name: &str) -> &'a str {
    object.iter().find(|(found, _)| found.eq_ignore_ascii_case(name)).map_or("", |(_, value)| value)
}

fn show(how: &How, value: &str) -> String {
    match how {
        _ if value.is_empty() => String::new(),
        Number if ["65535", "4294967295"].contains(&value) => String::new(),
        Text | Number | Flag => value.to_string(),
        Pick(names) => value.parse::<usize>().ok().map_or(String::new(), |at| names.get(at).map_or_else(|| format!("código {at}"), |name| name.to_string())),
    }
}

/// As linhas de um objeto do WMI, pela tabela da classe dele.
fn describe(object: &Object, properties: &[(&'static str, &'static str, &'static str, How)]) -> Vec<Line> {
    properties
        .iter()
        .map(|(property, item, detail, how)| {
            // O detalhe pode ser outra propriedade: a razão de não funcionar.
            let detail = if detail.ends_with("Reason") { show(&Pick(MISSED), get(object, detail)) } else { detail.to_string() };
            line(*item, show(how, get(object, property)), detail)
        })
        .collect()
}

/// A placa de um objeto: pelo identificador ou, se ele não o traz, pelo nome.
fn owner(object: &Object, names: &HashMap<String, String>) -> Option<String> {
    let id = get(object, "InstanceID");
    let own = id.find('{').and_then(|from| Some(id[from..from + id[from..].find('}')? + 1].to_uppercase()));
    own.filter(|guid| names.values().any(|known| known == guid)).or_else(|| names.get(get(object, "Name")).cloned())
}

fn medium(code: &str) -> &'static str {
    match code {
        "1" | "9" => "Wi-Fi",
        "2" => "Modem a cabo",
        "3" => "Linha telefônica",
        "4" => "Rede elétrica",
        "5" => "DSL",
        "6" => "Fibre Channel",
        "7" => "FireWire",
        "8" => "Rede celular",
        "10" => "Bluetooth",
        "11" => "InfiniBand",
        "12" => "WiMAX",
        "13" => "Rádio de curta distância (UWB)",
        "14" => "Cabo de rede (802.3)",
        "15" => "Token Ring",
        "16" => "Infravermelho",
        _ => "",
    }
}

/// O que o Windows diz da placa como interface.
fn adapter_lines(object: &Object) -> Vec<Line> {
    let version = |major: &str, minor: &str| format!("{major}.{minor}");
    let duplex = get(object, "FullDuplex");
    let mut out = vec![
        line("Meio físico", medium(get(object, "NdisPhysicalMedium")), ""),
        line("Versão do NDIS do driver", version(get(object, "DriverMajorNdisVersion"), get(object, "DriverMinorNdisVersion")), "a interface de rede do Windows para que ele foi escrito"),
        line("VLAN", Some(get(object, "VlanID")).filter(|id| *id != "0").unwrap_or(""), "rede virtual dentro do mesmo cabo"),
        line("Os dois sentidos ao mesmo tempo", duplex, "full duplex"),
        line("Tem conector", get(object, "ConnectorPresent"), ""),
        line("Escondida nas Conexões de rede", get(object, "Hidden"), ""),
        line("Recebe todo o tráfego do cabo", get(object, "PromiscuousMode"), "modo promíscuo: algum programa está escutando a rede"),
        line("Feita para armazenamento (iSCSI)", get(object, "iSCSIInterface"), ""),
    ];
    // Só o que foge do comum interessa nestes.
    out.retain(|l| !(l.value == "Não" && ["Escondida nas Conexões de rede", "Feita para armazenamento (iSCSI)"].contains(&l.item.as_str())) && l.value != ".");
    out
}

/// A conexão da placa com o computador e o que o Windows anotou do dispositivo.
fn device_lines(id: &str) -> Vec<Line> {
    let Some(node) = Node::by_id(id) else { return Vec::new() };
    let mut out = Vec::new();
    let [now, most] = node.pci_link();
    if let Some((value, detail)) = now {
        out.push(line("Conexão com a placa-mãe", value, detail));
    }
    if let Some((value, detail)) = most {
        out.push(line("A maior conexão que ela aceita", value, detail));
    }
    if let Some(usb) = node.usb() {
        out.push(line("Conexão USB", usb.0, usb.1));
    }
    if let Some(on) = node.powered() {
        out.push(line("Ligada", yes_no(on), "o estado de energia do dispositivo"));
    }
    // O identificador já veio com o driver.
    out.extend(node.notes().into_iter().filter(|(item, ..)| *item != "Identificador no Windows").map(|(item, value, detail)| line(item, value, detail)));
    out
}

/// O que demora: o driver, as configurações e o que só o WMI conta.
pub fn details() -> Vec<(String, Vec<Entry>)> {
    let mut out: HashMap<String, Vec<Entry>> = HashMap::new();
    for guid in crate::nic::guids() {
        let nic = Nic::still(&guid);
        let mut entries = blocks(&nic.blocks, &[("Driver e dispositivo", CARD), ("Configurações do driver", SETTINGS)]);
        entries.extend(facts(CARD, "Dispositivo", device_lines(&nic.device)));
        out.insert(guid.to_uppercase(), entries);
    }
    let ask = |class: &str| wmi::query(NETWORK, &format!("SELECT * FROM {class}"), 512).unwrap_or_default();
    // Sem esta lista (antes do Windows 8) as outras classes também não existem.
    let adapters = ask("MSFT_NetAdapter");
    let mut names = HashMap::new();
    for object in &adapters {
        let guid = get(object, "InterfaceGuid").to_uppercase();
        names.insert(get(object, "Name").to_string(), guid.clone());
        out.entry(guid).or_default().extend(facts(INTERFACE, "", adapter_lines(object)));
    }
    if !adapters.is_empty() {
        for (class, part, properties) in CLASSES {
            for object in ask(class) {
                if let Some(guid) = owner(&object, &names) {
                    out.entry(guid).or_default().extend(facts(CARD, part, describe(&object, properties)));
                }
            }
        }
        for object in ask("MSFT_NetAdapterBindingSettingData") {
            if let Some(guid) = owner(&object, &names) {
                let state = if get(&object, "Enabled") == "Sim" { "Ligado" } else { "Desligado" };
                out.entry(guid).or_default().extend(facts(BINDINGS, "", vec![line(get(&object, "DisplayName"), state, get(&object, "ComponentID"))]));
            }
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(pairs: &[(&str, &str)]) -> Object {
        pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn a_placa_de_cada_objeto() {
        let names = HashMap::from([("Ethernet".to_string(), "{AA-1}".to_string())]);
        assert_eq!(owner(&object(&[("InstanceID", "{aa-1}::ms_tcpip"), ("Name", "x")]), &names).as_deref(), Some("{AA-1}"));
        assert_eq!(owner(&object(&[("InstanceID", "zz"), ("Name", "Ethernet")]), &names).as_deref(), Some("{AA-1}"));
        assert_eq!(owner(&object(&[("InstanceID", "{bb}")]), &names), None);
    }

    #[test]
    fn o_que_a_placa_nao_tem_nao_aparece() {
        let found = object(&[("WakeOnMagicPacket", "2"), ("ArpOffload", "0"), ("SelectiveSuspend", "9")]);
        let lines = facts(CARD, "", describe(&found, CLASSES[0].2));
        assert_eq!(lines.iter().map(|(_, _, l)| l.value.as_str()).collect::<Vec<_>>(), ["Sim", "código 9"]);
        let class = |name: &str| CLASSES.iter().find(|(class, ..)| *class == name).unwrap().2;
        let place = facts(CARD, "", describe(&object(&[("SlotNumber", "3"), ("NumaNode", "65535")]), class("MSFT_NetAdapterHardwareInfoSettingData")));
        assert_eq!(place.iter().map(|(_, _, l)| l.item.as_str()).collect::<Vec<_>>(), ["Encaixe"]);
        let rsc = describe(&object(&[("IPv4OperationalState", "Não"), ("IPv4FailureReason", "2")]), class("MSFT_NetAdapterRscSettingData"));
        assert_eq!((rsc[0].value.as_str(), rsc[0].detail.as_str()), ("Não", "um filtro de rede instalado não deixa"));
    }

    #[test]
    fn a_observacao_vai_para_a_coluna_dela() {
        let block = Block { title: "x", rows: vec![("Fluxo".into(), "Ligado  (padrão)".into())], missing: vec!["A", "B"] };
        assert_eq!(lines(&block), [line("Fluxo", "Ligado", "padrão"), line("O que este driver não informa", "2", "A · B")]);
    }
}
