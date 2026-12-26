//! O que foi escolhido, por alguém ou de fábrica, sobre a segurança e as falhas: a ativação,
//! o acesso de longe, a execução automática, a proteção dos arquivos do Windows e o que uma
//! tela azul grava. E os programas usados antes.

use super::*;
use crate::com;
use crate::used::{self, Used};

fn number(root: H, path: &str, name: &str) -> Option<u32> {
    Key::open(root, path)?.number(name)
}

pub fn security(facts: &mut Facts) {
    let system = (windows().major, windows().minor);
    if windows().nt && system >= (5, 1) {
        activation(facts);
        let policy = "Software\\Policies\\Microsoft\\Windows NT\\Terminal Services";
        // O que quem administra mandou vale mais do que a pessoa escolheu.
        let ruled = |place: &str, name: &str| match number(HKLM, policy, name) {
            Some(value) => (Some(value), tr("por política")),
            None => (number(HKLM, place, name), String::new()),
        };
        let switch = |on: bool| tr(if on { "ligado" } else { "desligado" });
        let server = format!("{CONTROL}\\Terminal Server");
        if let (Some(deny), by) = ruled(&server, "fDenyTSConnections") {
            let port = number(HKLM, &format!("{server}\\WinStations\\RDP-Tcp"), "PortNumber").filter(|_| deny == 0);
            facts.more("Área de Trabalho Remota", switch(deny == 0), joined(vec![port.map_or(String::new(), |port| fill("Porta {0}", &[&port.to_string()])), by]));
        }
        if let (Some(help), by) = ruled(&server, "fAllowToGetHelp") {
            facts.more("Assistência Remota", switch(help != 0), by);
        }
    }
    let policy = format!("{CURRENT}\\Policies\\Explorer");
    let chosen = [HKLM, HKCU].into_iter().find_map(|root| number(root, &policy, "NoDriveTypeAutoRun"));
    facts.more("Execução automática de discos e pendrives", chosen.map_or_else(|| tr("como veio com o Windows"), kinds_off), chosen.map_or(String::new(), |bits| format!("0x{bits:X}")));
    if !windows().nt {
        return;
    }
    if system.0 >= 5 {
        // 1 e 4 só calam os avisos ou os da próxima partida; tudo em um menos 98 é o desligado de vez.
        let state = match number(HKLM, &format!("{NT}\\Winlogon"), "SFCDisable").unwrap_or(0) {
            0 => "ligado",
            4 => "ligado, sem avisar",
            2 => "desligado até a próxima partida",
            _ => "desligado",
        };
        facts.more("Proteção de arquivos do Windows", tr(state), tr("devolve o original se um programa troca um arquivo do Windows"));
    }
    let lsa = format!("{CONTROL}\\Lsa");
    let anonymous = number(HKLM, &lsa, "RestrictAnonymous").unwrap_or(0);
    // Do XP em diante as contas têm uma regra só delas, ligada de fábrica.
    let accounts = if system >= (5, 1) { number(HKLM, &lsa, "RestrictAnonymousSAM").unwrap_or(1).max(anonymous) } else { anonymous };
    for (name, value) in [("Desconhecidos veem as contas daqui", accounts), ("Desconhecidos veem as pastas compartilhadas daqui", anonymous)] {
        facts.add(name, tr(match value {
            0 => "Pode ver",
            1 => "Não vê",
            _ => "Não vê nem se conecta",
        }));
    }
    facts.add("Senhas pela rede (NTLM)", tr(match number(HKLM, &lsa, "LmCompatibilityLevel").unwrap_or(0) {
        0 => "Envia LM e NTLM",
        1 => "Envia LM e NTLM, protegendo a sessão",
        2 => "Envia só NTLM",
        3 => "Envia só NTLMv2",
        4 => "Envia só NTLMv2 e recusa LM",
        5 => "Envia só NTLMv2 e recusa LM e NTLM",
        _ => "",
    }));
}

/// Em que tipos de unidade a execução automática está desligada (um bit por tipo).
fn kinds_off(bits: u32) -> String {
    let kinds: Vec<String> = [(0x4, "disquetes e pendrives"), (0x8, "discos fixos"), (0x10, "unidades de rede"), (0x20, "CD-ROM")].iter().filter(|(bit, _)| bits & bit != 0).map(|(_, name)| tr(name)).collect();
    match kinds.len() {
        0 => tr("ligada em todas as unidades"),
        4 => tr("desligada em todas as unidades"),
        _ => fill("desligada em: {0}", &[&kinds.join(", ")]),
    }
}

fn activation(facts: &mut Facts) {
    let Some(library) = com::Library::open() else { return };
    for found in com::query(&library, "root\\cimv2", r"SELECT ActivationRequired, RemainingGracePeriod FROM Win32_WindowsProductActivation", &["ActivationRequired", "RemainingGracePeriod"]) {
        let (state, left) = activated(&found[0], &found[1]);
        facts.more("Ativação", state, left);
    }
}

/// O estado da ativação e os dias que restam; ativado, o Windows diz um número sem sentido.
fn activated(required: &str, days: &str) -> (String, String) {
    match required {
        "0" => (tr("Ativado"), String::new()),
        "" => Default::default(),
        _ => (tr("Não ativado"), days.parse::<u32>().ok().filter(|days| *days < 1000).map_or(String::new(), |days| fill("restam {0} dias", &[&days.to_string()]))),
    }
}

/// O que o Windows NT faz numa tela azul, e os arquivos que ele já gravou.
pub fn crashes(facts: &mut Facts) {
    facts.group("O que uma tela azul grava");
    let path = format!("{CONTROL}\\CrashControl");
    let Some(key) = Key::open(HKLM, &path) else { return };
    let on = |name: &str| key.number(name).map_or(String::new(), |value| tr(yes_no(value != 0)));
    let kind = key.number("CrashDumpEnabled");
    facts.more("Guarda da memória", kind.map_or(String::new(), |kind| tr(match kind {
        0 => "Nada",
        1 => "A memória inteira",
        2 => "A memória do kernel",
        3 => "Um resumo pequeno",
        _ => "",
    })), tr("serve para achar o driver culpado"));
    facts.add("Reinicia sozinho", on("AutoReboot"));
    facts.add("Grava por cima do anterior", on("Overwrite"));
    let place = |name: &str, usual: &str| expand(&key.text(name).filter(|path| !path.is_empty()).unwrap_or_else(|| usual.to_string()));
    let (whole, small) = (place("DumpFile", "%SystemRoot%\\MEMORY.DMP"), place("MinidumpDir", "%SystemRoot%\\Minidump"));
    if matches!(kind, Some(1 | 2)) {
        facts.add("Arquivo da memória", &whole);
    }
    if kind == Some(3) {
        facts.add("Pasta dos resumos", &small);
    }
    let mut files: Vec<(u64, u32, String, &str)> = sys::stamp_of(&whole).map(|(at, size)| (at, size, whole.clone(), "memória inteira de uma tela azul")).into_iter().collect();
    files.extend(files_in(&small).into_iter().filter(|file| file.to_ascii_lowercase().ends_with(".dmp")).filter_map(|file| {
        let path = format!("{small}\\{file}");
        sys::stamp_of(&path).map(|(at, size)| (at, size, path, "resumo de uma tela azul"))
    }));
    files.sort_by_key(|(at, ..)| core::cmp::Reverse(*at));
    for (at, bytes, path, what) in files.into_iter().take(30) {
        facts.item(name_of(&path), size(bytes as u64), joined(vec![moment(at), tr(what)]), &path);
    }
}

/// Os programas que alguém já abriu neste computador, os mais novos primeiro.
pub fn programs(facts: &mut Facts) {
    facts.group("Programas usados antes");
    let line = |facts: &mut Facts, used: Used, whose: &str| {
        let path = if used.path.contains('\\') { used.path.clone() } else { String::new() };
        facts.item(name_of(&used.path), fill("{0}, a última em {1}", &[&used.times.to_string(), &moment(used.last)]), joined(vec![path.clone(), tr(whose)]), &path);
    };
    let own = used::opened();
    let all = used::prefetched();
    // Quem já está na primeira lista, com o caminho, não se repete na segunda.
    let others: Vec<Used> = all.into_iter().filter(|used| !own.iter().any(|known| name_of(&known.path).eq_ignore_ascii_case(&used.path))).collect();
    own.into_iter().take(60).for_each(|used| line(facts, used, "por quem está usando o computador"));
    others.into_iter().take(60).for_each(|used| line(facts, used, "por qualquer conta ou pelo próprio Windows"));
}

/// O servidor de onde o relógio do computador é acertado; do 2000 em diante.
pub fn time_server(facts: &mut Facts) {
    let path = "System\\CurrentControlSet\\Services\\W32Time\\Parameters";
    if !windows().nt || Key::open(HKLM, path).is_none() {
        return;
    }
    let (kind, servers) = (from(path, "Type"), from(path, "NtpServer"));
    // "time.windows.com,0x1": depois da vírgula vão as opções.
    let servers = servers.split_whitespace().map(|one| one.split(',').next().unwrap_or(one)).collect::<Vec<_>>().join(", ");
    match kind.to_ascii_lowercase().as_str() {
        "nosync" => facts.add("Servidor de horário", tr("nenhum: o relógio não é acertado sozinho")),
        "nt5ds" => facts.more("Servidor de horário", tr("o do domínio"), servers),
        _ => facts.add("Servidor de horário", servers),
    }
}

/// A Lixeira de todas as unidades, pela conta do próprio Windows.
pub fn recycle_bin(facts: &mut Facts) {
    // `SHQUERYRBINFO`, sem espaço entre os campos: o tamanho, os bytes e os itens.
    let mut about = [20u32, 0, 0, 0, 0];
    if unsafe { SHQueryRecycleBinA(0, about.as_mut_ptr()) } != 0 {
        return;
    }
    let (bytes, items) = (about[1] as u64 | (about[2] as u64) << 32, about[3]);
    facts.more("Lixeira", if items == 0 { tr("vazia") } else { size(bytes) }, if items == 0 { String::new() } else { fill("{0} itens", &[&thousands(items as u64)]) });
}

/// Os idiomas em que a interface deste Windows sabe aparecer; do 2000 em diante.
pub fn languages(facts: &mut Facts) {
    unsafe extern "system" fn each(id: *const u8, list: isize) -> i32 {
        unsafe { (*(list as *mut Vec<String>)).push(from_page_pointer(id)) };
        1
    }
    let mut list: Vec<String> = Vec::new();
    unsafe { EnumUILanguagesA(each, 0, &mut list as *mut _ as isize) };
    let named = |id: String| {
        let mut name = [0u8; 100];
        let number = u32::from_str_radix(&id, 16).ok()?;
        (unsafe { GetLocaleInfoA(number, 2, name.as_mut_ptr(), 100) } != 0).then(|| from_page(&name))
    };
    facts.add("Idiomas da interface instalados", list.into_iter().filter_map(named).collect::<Vec<_>>().join(", "));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execucao_automatica_por_tipo() {
        assert_eq!([kinds_off(0x91), kinds_off(0), kinds_off(0xFF)], [fill("desligada em: {0}", &[&tr("unidades de rede")]), tr("ligada em todas as unidades"), tr("desligada em todas as unidades")]);
    }

    #[test]
    fn ativacao_do_xp() {
        assert_eq!(activated("0", "2147483647"), (tr("Ativado"), String::new()));
        assert_eq!(activated("1", "12"), (tr("Não ativado"), fill("restam {0} dias", &["12"])));
        assert_eq!(activated("", ""), Default::default());
    }
}
