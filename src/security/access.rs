//! O que abre a porta: a elevação, a entrada sem senha, o acesso de longe e os scripts.
//! Tudo vem do registro; onde há política da empresa, é ela que vale.

use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_ANY, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW};
use windows::core::PCWSTR;

use super::{LOGON, REMOTE, SCRIPTS, UAC, switch};
use crate::facts::{Entry, Line, line, number, text, under, yes_no};
use crate::person;
use crate::ui::wide;

const COMPANY: &str = "por política da empresa ou de um programa";

pub fn all() -> Vec<Entry> {
    let mut out = under(UAC, uac());
    out.extend(under(LOGON, logon()));
    out.extend(under(REMOTE, remote()));
    out.extend(under(SCRIPTS, scripts()));
    out.extend(under(SCRIPTS, autorun()));
    out
}

fn uac() -> Vec<Line> {
    let get = |name: &str| number(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System", name);
    let consent = match get("ConsentPromptBehaviorAdmin") {
        Some(0) => "Elevar sem perguntar",
        Some(1) => "Pedir credenciais na área de trabalho segura",
        Some(2) => "Pedir confirmação na área de trabalho segura (sempre notificar)",
        Some(3) => "Pedir credenciais",
        Some(4) => "Pedir confirmação",
        Some(5) => "Pedir confirmação para programas que não são do Windows (padrão)",
        _ => "Não informado",
    };
    let common = match get("ConsentPromptBehaviorUser") {
        Some(0) => "Negar sem perguntar",
        Some(1) => "Pedir credenciais na área de trabalho segura",
        Some(3) => "Pedir credenciais",
        _ => "Não informado",
    };
    let lua = get("EnableLUA");
    let mut out = vec![
        line("Controle de Conta de Usuário (UAC)", switch(lua), "").alert(lua == Some(0)),
        line("Pedido de elevação para administradores", consent, "").alert(get("ConsentPromptBehaviorAdmin") == Some(0)),
        line("Pedido de elevação para os outros usuários", common, ""),
        line("Área de trabalho segura no pedido", switch(get("PromptOnSecureDesktop")), "nenhum outro programa clica no pedido").alert(get("PromptOnSecureDesktop") == Some(0)),
        line("Conta Administrador também pede confirmação", yes_no(get("FilterAdministratorToken") == Some(1)), "a conta que já vem com o Windows"),
        line("Contas daqui administram este computador pela rede", yes_no(get("LocalAccountTokenFilterPolicy") == Some(1)), "").alert(get("LocalAccountTokenFilterPolicy") == Some(1)),
    ];
    // Só do Windows 11 24H2 em diante: antes, não há o que dizer.
    const SUDO: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Sudo";
    let (sudo, by) = ruled(number(r"SOFTWARE\Policies\Microsoft\Windows\Sudo", "Enabled"), number(SUDO, "Enabled"));
    let newer = crate::facts::text(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber").parse::<u32>().is_ok_and(|build| build >= 26_100);
    if sudo.is_some() || newer {
        out.push(line("Comando sudo", elevating(sudo.unwrap_or(0)), if by.is_empty() { "eleva um comando sem abrir outro terminal" } else { by }));
    }
    out
}

/// Como o sudo do Windows eleva.
fn elevating(mode: u32) -> &'static str {
    match mode {
        0 => "Desativado",
        1 => "Ativado, numa janela nova",
        2 => "Ativado, na mesma janela e sem digitar",
        3 => "Ativado, na mesma janela",
        _ => "Não informado",
    }
}

/// `NoDriveTypeAutoRun`: um bit por tipo de unidade. Sem valor, vale o 0x91 do Windows.
fn barred_drives(mask: Option<u32>, bit: u32) -> bool {
    mask.unwrap_or(0x91) & bit != 0
}

/// O que acontece ao pôr um pendrive ou um disco: a política do computador vale sobre a da conta.
fn autorun() -> Vec<Line> {
    const POLICY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    const HANDLERS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\AutoplayHandlers";
    let own = |path: &str, name: &str| person::key(path).and_then(|key| key.dword(name));
    let machine = number(POLICY, "NoDriveTypeAutoRun");
    let mask = machine.or_else(|| own(POLICY, "NoDriveTypeAutoRun"));
    let by = if mask.is_some() { COMPANY } else { "" };
    let off = own(HANDLERS, "DisableAutoplay") == Some(1);
    let opens = |bit: u32| match () {
        () if barred_drives(mask, bit) => ("Bloqueada", by),
        () if off => ("Desligada", "escolhido para este usuário"),
        () => ("Permitida", "o Windows oferece o que abrir ao colocar um"),
    };
    let (sticks, about) = opens(0x04);
    let (discs, told) = opens(0x20);
    // 1 = nunca executa; sem valor, só o que está num CD ou DVD, e perguntando.
    let runs = match number(POLICY, "NoAutorun").or_else(|| own(POLICY, "NoAutorun")) {
        Some(1) => ("Nunca", COMPANY),
        Some(2) => ("Sempre, sem perguntar", COMPANY),
        _ => ("Só de CD e DVD, perguntando antes", "o padrão do Windows"),
    };
    vec![
        line("Reprodução automática de pendrives", sticks, about),
        line("Reprodução automática de CD e DVD", discs, told),
        line("Programa que o próprio disco manda abrir (autorun.inf)", runs.0, runs.1).alert(runs.0.starts_with("Sempre")),
    ]
}

/// Um valor de texto, sem passar pelos vizinhos dele.
fn single(path: &str, name: &str) -> String {
    let (path, name, mut out) = (wide(path), wide(name), [0u16; 256]);
    let mut size = size_of_val(&out) as u32;
    let found = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(path.as_ptr()), PCWSTR(name.as_ptr()), RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, None, Some(out.as_mut_ptr().cast()), Some(&mut size)) };
    if found.is_err() { String::new() } else { String::from_utf16_lossy(&out[..out.iter().position(|&c| c == 0).unwrap_or(0)]) }
}

/// O valor existe? Sem espaço para a resposta, o Windows não entrega o conteúdo.
fn exists(path: &str, name: &str) -> bool {
    let (path, name) = (wide(path), wide(name));
    unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(path.as_ptr()), PCWSTR(name.as_ptr()), RRF_RT_ANY | RRF_SUBKEY_WOW6464KEY, None, None, None) }.is_ok()
}

fn logon() -> Vec<Line> {
    let winlogon = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
    let system = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
    // Aqui se lê valor por valor: a lista inteira da chave traria a senha junto.
    let automatic = single(winlogon, "AutoAdminLogon") == "1";
    let mut out = vec![line("Entrada automática, sem senha", yes_no(automatic), if automatic { single(winlogon, "DefaultUserName") } else { String::new() }).alert(automatic)];
    // Só se diz que ela está lá: o conteúdo nunca é lido nem mostrado.
    if exists(winlogon, "DefaultPassword") {
        out.push(line("Senha guardada às claras no registro", "Sim", "a da entrada automática; qualquer programa consegue lê-la").alert(true));
    }
    let blank = number(r"SYSTEM\CurrentControlSet\Control\Lsa", "LimitBlankPasswordUse");
    out.push(line("Contas sem senha só entram aqui, no teclado", yes_no(blank != Some(0)), "").alert(blank == Some(0)));
    out.push(line("Esconde o último usuário na tela de entrada", yes_no(number(system, "dontdisplaylastusername") == Some(1)), ""));
    if let Some(seconds) = number(system, "InactivityTimeoutSecs").filter(|seconds| *seconds > 0) {
        out.push(line("Bloqueia a tela sem uso", format!("Depois de {}", crate::facts::lasted(seconds as u64 * 1000)), COMPANY));
    }
    let cached = single(winlogon, "CachedLogonsCount");
    out.push(line("Entradas do domínio guardadas", cached, "para entrar com a rede da empresa fora do ar"));
    out
}

/// Um serviço que atende de fora: ausente, desativado, manual ou no ar.
fn door(label: &str, service: &str, detail: &str, risky: bool) -> Line {
    let start = number(&format!(r"SYSTEM\CurrentControlSet\Services\{service}"), "Start");
    let value = match start {
        Some(2) => "Ativado",
        Some(3) => "Manual (inicia quando preciso)",
        Some(4) => "Desativado",
        None => "Ausente",
        _ => "Não informado",
    };
    line(label, value, detail).alert(risky && value == "Ativado")
}

/// A política vale sobre o que a pessoa escolheu.
fn ruled(policy: Option<u32>, own: Option<u32>) -> (Option<u32>, &'static str) {
    if policy.is_some() { (policy, COMPANY) } else { (own, "") }
}

/// O que um desconhecido enxerga: as contas e o que está compartilhado. São dois ajustes, e o das
/// contas vem ligado de fábrica mesmo sem estar escrito.
fn strangers(everything: Option<u32>, accounts: Option<u32>) -> (&'static str, &'static str) {
    let all = match everything {
        Some(0) | None => "Pode ver",
        Some(1) => "Não vê",
        Some(_) => "Não vê nem se conecta",
    };
    (if all == "Pode ver" && accounts != Some(0) { "Não vê" } else { all }, all)
}

fn remote() -> Vec<Line> {
    let server = r"SYSTEM\CurrentControlSet\Control\Terminal Server";
    let policy = r"SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services";
    let listener = format!(r"{server}\WinStations\RDP-Tcp");
    let (deny, by) = ruled(number(policy, "fDenyTSConnections"), number(server, "fDenyTSConnections"));
    let on = deny == Some(0);
    let mut out = vec![line("Área de Trabalho Remota", switch(deny.map(|deny| u32::from(deny == 0))), by)];
    if on {
        let (level, by) = ruled(number(policy, "UserAuthentication"), number(&listener, "UserAuthentication"));
        out.push(line("Pede a senha antes de abrir a tela (NLA)", yes_no(level == Some(1)), by).alert(level != Some(1)));
        out.push(line("Porta da Área de Trabalho Remota", number(&listener, "PortNumber").map_or(String::new(), |port| port.to_string()), ""));
        let (layer, by) = ruled(number(policy, "SecurityLayer"), number(&listener, "SecurityLayer"));
        let layer = match layer {
            Some(0) => "RDP (antiga)",
            Some(1) => "A melhor que os dois aceitarem",
            Some(2) => "TLS",
            _ => "",
        };
        out.push(line("Proteção da conexão", layer, by).alert(layer.starts_with("RDP")));
    }
    let (help, by) = ruled(number(policy, "fAllowToGetHelp"), number(r"SYSTEM\CurrentControlSet\Control\Remote Assistance", "fAllowToGetHelp"));
    out.push(line("Assistência Remota", switch(help), by));
    out.push(door("Administração remota (WinRM)", "WinRM", "comandos do PowerShell vindos de outro computador", false));
    out.push(door("Servidor SSH", "sshd", "linha de comando de longe", false));
    out.push(door("Registro remoto", "RemoteRegistry", "outro computador lê e muda o registro deste", true));
    out.push(door("Servidor Telnet", "TlntSvr", "a senha passa às claras pela rede", true));
    let lsa = r"SYSTEM\CurrentControlSet\Control\Lsa";
    // O mesmo que a página Rede diz: o que vale, e não só o que está no registro.
    let [server, client, guest] = crate::network::share_rules();
    out.push(line("Exige assinatura de quem usa as pastas daqui", server, ""));
    out.push(line("Exige assinatura das pastas dos outros", client, ""));
    out.push(line("Visitante sem senha nas pastas dos outros", guest.clone(), "").alert(guest == "Sim"));
    let (accounts, shares) = strangers(number(lsa, "RestrictAnonymous"), number(lsa, "RestrictAnonymousSAM"));
    out.push(line("Desconhecidos veem as contas daqui", accounts, "quem se liga pela rede sem dizer quem é").alert(accounts == "Pode ver"));
    out.push(line("Desconhecidos veem o que está compartilhado aqui", shares, "só os nomes, não o que há dentro"));
    let manager = match number(lsa, "LmCompatibilityLevel") {
        // Sem o valor, do Vista em diante vale o 3.
        None | Some(3) => "Envia só NTLMv2",
        Some(0) => "Envia LM e NTLM",
        Some(1) => "Envia LM e NTLM, protegendo a sessão",
        Some(2) => "Envia só NTLM",
        Some(4) => "Envia só NTLMv2 e recusa LM",
        Some(5) => "Envia só NTLMv2 e recusa LM e NTLM",
        _ => "",
    };
    out.push(line("Senhas pela rede (NTLM)", manager, "").alert(matches!(number(lsa, "LmCompatibilityLevel"), Some(0..=1))));
    out
}

/// As políticas do PowerShell, da mais fechada à mais aberta.
fn execution(name: &str) -> &'static str {
    match name.to_lowercase().as_str() {
        "restricted" => "Nenhum script",
        "allsigned" => "Só os assinados",
        "remotesigned" => "Os daqui e os assinados",
        "unrestricted" => "Todos, com aviso nos da Internet",
        "bypass" => "Todos, sem aviso",
        _ => "",
    }
}

fn scripts() -> Vec<Line> {
    const SHELL: &str = r"SOFTWARE\Microsoft\PowerShell\1\ShellIds\Microsoft.PowerShell";
    const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\PowerShell";
    let forced = match number(POLICY, "EnableScripts") {
        Some(0) => "Restricted".to_string(),
        Some(_) => text(POLICY, "ExecutionPolicy"),
        None => String::new(),
    };
    let (user, machine) = (person::value(SHELL, "ExecutionPolicy"), text(SHELL, "ExecutionPolicy"));
    // A ordem em que o PowerShell procura.
    let (name, from) = [(forced, COMPANY), (user, "escolhido para este usuário"), (machine, "escolhido para o computador")]
        .into_iter()
        .find(|(name, _)| !execution(name).is_empty())
        .unwrap_or((String::new(), "ninguém escolheu: vale o padrão, que nos computadores pessoais é nenhum"));
    let allowed = if name.is_empty() { "Padrão do Windows" } else { execution(&name) };
    let logged = |place: &str, name: &str| if number(&format!("{POLICY}\\{place}"), name) == Some(1) { "Ligado" } else { "Desligado" };
    let host = r"SOFTWARE\Microsoft\Windows Script Host\Settings";
    // Pode ser número ou texto, conforme quem escreveu.
    let off = |dword: Option<u32>, text: String| dword == Some(0) || text == "0";
    let blocked = off(number(host, "Enabled"), text(host, "Enabled")) || off(person::key(host).and_then(|key| key.dword("Enabled")), person::value(host, "Enabled"));
    vec![
        line("Scripts do PowerShell", allowed, if name.is_empty() { from.to_string() } else { format!("{name} · {from}") }).alert(allowed == "Todos, sem aviso"),
        line("Registro dos scripts do PowerShell", logged("ScriptBlockLogging", "EnableScriptBlockLogging"), "o que cada script fez fica no registro de eventos"),
        line("Registro dos módulos do PowerShell", logged("ModuleLogging", "EnableModuleLogging"), ""),
        line("Cópia de tudo que se digita no PowerShell", logged("Transcription", "EnableTranscripting"), ""),
        line("Scripts do Windows (.vbs, .js)", if blocked { "Bloqueados" } else { "Permitidos" }, ""),
    ]
}

/// Dois recursos antigos que só o Windows sabe dizer se ainda estão ligados, e demora.
pub fn legacy() -> Vec<Entry> {
    let query = "SELECT Name, InstallState FROM Win32_OptionalFeature WHERE Name='SMB1Protocol' OR Name='MicrosoftWindowsPowerShellV2'";
    let Ok(found) = crate::wmi::query(r"root\cimv2", query, 4) else { return Vec::new() };
    let state = |name: &str| found.iter().find(|row| crate::facts::field(row, "Name") == name).map(|row| crate::facts::field(row, "InstallState"));
    let mut out = Vec::new();
    // O Windows 7 não o lista: lá ele faz parte do sistema, e só o registro o desliga.
    let service = r"SYSTEM\CurrentControlSet\Services\LanmanServer\Parameters";
    let smb = match state("SMB1Protocol") {
        Some("1") | None if number(service, "SMB1") == Some(0) => "Desligado",
        Some("1") => "Ligado",
        None if crate::compat::version() < (6, 2) => "Ligado",
        None => "Não informado",
        Some("2") => "Desligado",
        Some(_) => "Ausente",
    };
    out.extend(under(REMOTE, [line("SMB 1", smb, "o compartilhamento de arquivos antigo, por onde já entraram vírus de rede").alert(smb == "Ligado")]));
    let shell = match state("MicrosoftWindowsPowerShellV2") {
        Some("1") => "Ligado",
        Some("2") => "Desligado",
        Some(_) => "Ausente",
        None => "",
    };
    out.extend(under(SCRIPTS, [line("PowerShell 2", shell, "a versão antiga não deixa registro do que faz")]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quem_manda_e_a_politica() {
        assert_eq!(ruled(Some(1), Some(0)), (Some(1), COMPANY));
        assert_eq!((ruled(None, Some(0)), ruled(None, None)), ((Some(0), ""), (None, "")));
        assert_eq!((execution("RemoteSigned"), execution("Undefined"), execution("bypass")), ("Os daqui e os assinados", "", "Todos, sem aviso"));
    }

    #[test]
    fn pendrives_e_sudo() {
        assert_eq!([(None, 0x04), (Some(0xFF), 0x04), (Some(0x95), 0x04), (None, 0x20)].map(|(mask, bit)| barred_drives(mask, bit)), [false, true, true, false]);
        assert_eq!((elevating(0), elevating(3), elevating(9)), ("Desativado", "Ativado, na mesma janela", "Não informado"));
    }

    #[test]
    fn contas_e_pastas_sao_dois_ajustes() {
        // De fábrica: as contas escondidas, os nomes das pastas à vista.
        assert_eq!(strangers(None, None), ("Não vê", "Pode ver"));
        assert_eq!(strangers(Some(0), Some(0)), ("Pode ver", "Pode ver"));
        assert_eq!((strangers(Some(1), Some(0)), strangers(Some(2), None).0), (("Não vê", "Não vê"), "Não vê nem se conecta"));
    }
}
