//! Os pontos de partida do sistema: o que o Windows roda ou carrega ao ligar, na tela de
//! entrada, no logon ou dentro de cada programa. Só leitura: cada linha guarda o caminho
//! do registro, para abri-lo no editor.

use windows::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_SAM_FLAGS};

use super::{Finder, Found, Item, LOGON, add_group, class_item, open, own, person, reg_text, text_of};
use crate::sections::{Data, reg_list};

pub(super) const NT: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
pub(super) const CURRENT: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion";
pub(super) const CONTROL: &str = "SYSTEM\\CurrentControlSet\\Control";
pub(super) const SERVICES: &str = "SYSTEM\\CurrentControlSet\\Services";

pub(super) const BOOT: &str = "Na inicialização";
const ENTRY: &str = "Na tela de entrada";
const PRINTING: &str = "Ao iniciar o serviço de impressão";

/// As duas visões do registro de programas: 64 bits e 32 bits (WOW6432Node).
pub(super) const VIEWS: [(REG_SAM_FLAGS, &str); 2] = [(KEY_WOW64_64KEY, ""), (KEY_WOW64_32KEY, "WOW6432Node\\")];

/// Como o Editor do Registro escreve uma chave de HKLM\SOFTWARE numa visão.
pub(super) fn shown(path: &str, node: &str) -> String {
    let node_at = path.find('\\').filter(|at| path[..*at].eq_ignore_ascii_case("SOFTWARE"));
    match node_at {
        Some(at) => format!("HKEY_LOCAL_MACHINE\\{}\\{node}{}", &path[..at], &path[at + 1..]),
        None => format!("HKEY_LOCAL_MACHINE\\{path}"),
    }
}

/// O que é da visão de 32 bits diz isso no nome: ao lado há, em geral, o mesmo de 64.
pub(super) fn bits(item: Item, node: &str) -> Item {
    if node.is_empty() { item } else { Item { name: format!("{} (32 bits)", item.name), ..item } }
}

/// O programa de um valor de texto do registro, se ele existe e não está vazio.
fn program(label: &str, path: &str, (view, node): (REG_SAM_FLAGS, &str), value: &str, finder: &Finder, when: &str) -> Option<Item> {
    let key = open(label, path, view)?;
    let command = key.value(value).map(|(kind, data)| reg_text(kind, &data)).filter(|text| !matches!(text.trim(), "" | "-"))?;
    let registry = if label == "HKLM" { shown(path, node) } else { person::shown(label, path) };
    // "a.exe, b.exe" ou "a.exe /opção": vale o primeiro programa.
    let found = finder.program(command.split(',').find(|part| !part.trim().is_empty()).unwrap_or(""));
    Some(bits(Item::fixed(&registry, &format!("{node}{path}{value}"), value, command, found, when).changed_by(key.written()), node))
}

/// O que cada conta pode ter, além das chaves Run: o shell, os programas do win.ini, o
/// script de logon, a proteção de tela e o que o prompt de comando roda.
pub(super) fn of_account(label: &str, finder: &Finder) -> Vec<Item> {
    const DESKTOP: &str = "Control Panel\\Desktop";
    let native = VIEWS[0];
    let mut out = Vec::new();
    for value in ["Shell", "Userinit", "Taskman"] {
        out.extend(program(label, &format!("{NT}\\Winlogon"), native, value, finder, LOGON));
    }
    for value in ["Load", "Run"] {
        out.extend(program(label, &format!("{NT}\\Windows"), native, value, finder, LOGON));
    }
    out.extend(program(label, &format!("{CURRENT}\\Policies\\System"), native, "Shell", finder, LOGON).map(|item| item.note("por política")));
    out.extend(program(label, "Environment", native, "UserInitMprLogonScript", finder, LOGON));
    out.extend(program(label, "SOFTWARE\\Microsoft\\Command Processor", native, "AutoRun", finder, "A cada prompt de comando"));
    for (path, policy) in [(DESKTOP.to_string(), false), (format!("SOFTWARE\\Policies\\Microsoft\\Windows\\{DESKTOP}"), true)] {
        let off = text_of(label, &path, KEY_WOW64_64KEY, "ScreenSaveActive").trim() == "0";
        let item = program(label, &path, native, "SCRNSAVE.EXE", finder, "Com o computador ocioso").map(|item| item.ignored(off, "Desativada"));
        out.extend(item.map(|item| if policy { item.note("por política") } else { item }));
    }
    out
}

pub(super) fn read(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    const SYSTEM: [&str; 1] = ["Sistema"];
    logon(data, items, finder);
    let mut add = |title: &str, new: Vec<Item>| add_group(data, items, &SYSTEM, title, new);

    add("Tela de entrada — provedores de credenciais", credentials(finder));
    add("AppInit_DLLs — carregadas em todos os programas", injected(finder));
    add("AppCertDlls — carregadas em quem inicia programas", certified(finder));
    add("Active Setup — componentes instalados", active_setup(finder));
    add("Depuradores de imagem — rodam no lugar do programa (Image File Execution Options)", debuggers(finder));
    add("Ao encerrar ou travar um programa", endings(finder));
    add("Partida do sistema — gerenciador de sessão", session(finder));
    add("LSA — pacotes de autenticação, de segurança e de aviso de senha", security(finder));
    add("Rede — provedores, na ordem em que são perguntados", network(finder));
    add("Diretiva de grupo — scripts e extensões", policy(finder));
    add("Monitores de impressão", printing(finder, "Monitors", "Driver"));
    add("Provedores de impressão", printing(finder, "Providers", "Name"));
    add("Processadores de impressão", print_processors(finder));
    add("Provedores de hora", time(finder));
    add("Sessão remota", remote(finder));
    add("Associações dos arquivos executáveis", associations(finder));
    add("AMSI — quem examina scripts e arquivos", scanners(finder));
    add("PowerShell — perfis que rodam em cada janela", profiles());
    add("Netsh — auxiliares", helpers(finder));
}

/// Os antivírus que o Windows consulta antes de rodar um script.
fn scanners(finder: &Finder) -> Vec<Item> {
    let list = "SOFTWARE\\Microsoft\\AMSI\\Providers";
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        for clsid in open("HKLM", list, view).map(|key| key.subkeys()).unwrap_or_default().into_iter().filter(|name| name.starts_with('{')) {
            let path = format!("{list}\\{clsid}");
            let Some(key) = open("HKLM", &path, view) else { continue };
            out.push(bits(class_item(format!("fixo||{}|amsi", shown(&path, node)), &key.text(""), &clsid, view, finder, "Ao rodar um script"), node).changed(key.written()));
        }
    }
    out
}

/// As DLLs que o `netsh` carrega sempre que alguém o chama.
fn helpers(finder: &Finder) -> Vec<Item> {
    let path = "SOFTWARE\\Microsoft\\NetSh";
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        let Some(key) = open("HKLM", path, view) else { continue };
        for (name, kind, bytes) in key.values() {
            let library = reg_text(kind, &bytes);
            if !library.is_empty() {
                let found = finder.library(&library, !node.is_empty());
                out.push(bits(Item::fixed(&shown(path, node), &format!("{node}{name}"), if name.is_empty() { library.clone() } else { name }, library, found, "Ao usar o netsh"), node).changed_by(key.written()));
            }
        }
    }
    out
}

/// Os scripts que o PowerShell roda ao abrir, de todos e de cada conta; só os que existem.
fn profiles() -> Vec<Item> {
    const NAMES: [&str; 3] = ["profile.ps1", "Microsoft.PowerShell_profile.ps1", "Microsoft.PowerShellISE_profile.ps1"];
    let windows = crate::sections::windows_directory();
    // O do Windows, nas duas visões, e o que se instala à parte, uma pasta por versão.
    let mut folders: Vec<(String, String)> = ["System32", "SysWOW64"].map(|system| (String::new(), format!("{windows}\\{system}\\WindowsPowerShell\\v1.0"))).to_vec();
    for root in ["%ProgramW6432%", "%ProgramFiles%"] {
        let versions = std::fs::read_dir(format!("{}\\PowerShell", crate::sections::expand(root)));
        folders.extend(versions.into_iter().flatten().flatten().map(|entry| (String::new(), entry.path().to_string_lossy().into_owned())));
    }
    let documents = |who: String, folder: String| ["WindowsPowerShell", "PowerShell"].map(|name| (who.clone(), format!("{folder}\\{name}")));
    if let Some(folder) = person::folder("Personal") {
        folders.extend(documents(crate::elevate::owner_name(), folder.to_string_lossy().into_owned()));
    }
    for (sid, profile) in person::others().into_iter().filter(|(_, profile)| !profile.is_empty()) {
        folders.extend(documents(person::account(&sid), format!("{profile}\\Documents")));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for (who, folder) in folders {
        for name in NAMES {
            let file = format!("{folder}\\{name}");
            if super::is_network(&file) || seen.contains(&file.to_lowercase()) || !std::path::Path::new(&*crate::compat::native(&file)).is_file() {
                continue;
            }
            seen.push(file.to_lowercase());
            let mut item = Item::new(format!("fixo||arquivo:{file}|perfil"), name, file.as_str(), Found { file: file.clone(), missing: false }, "Em cada janela do PowerShell");
            item.changed = super::file_date(&file);
            item.account = if who.is_empty() { "todos os usuários".to_string() } else { who.clone() };
            out.push(item);
        }
    }
    out
}

/// A opção de abrir de novo, no próximo logon, os aplicativos que estavam abertos ao sair
/// (Windows 10 em diante). Quem nunca mexeu nela não tem o valor.
fn reopened() -> Option<Item> {
    let path = format!("{NT}\\Winlogon");
    let on = open("HKCU", &path, KEY_WOW64_64KEY)?.dword("RestartApps")? != 0;
    let item = Item::fixed(&person::shown("HKCU", &path), "RestartApps", "Reabrir os aplicativos que estavam abertos", "", Found::default(), LOGON);
    Some(own(item, "HKCU").ignored(!on, "Desativado"))
}

/// Logon do Windows: o shell, o que roda ao entrar e as listas antigas.
fn logon(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    let winlogon = format!("{NT}\\Winlogon");
    let mut new = Vec::new();
    for value in ["Shell", "Userinit", "Taskman", "AppSetup", "VmApplet", "System"] {
        new.extend(program("HKLM", &winlogon, VIEWS[0], value, finder, LOGON).map(|item| own(item, "HKLM")));
    }
    // O Windows Vista aposentou estes dois: quem os escreve não é chamado.
    const RETIRED: &str = "Este Windows não usa mais";
    new.extend(program("HKLM", &winlogon, VIEWS[0], "GinaDLL", finder, ENTRY).map(|item| item.ignored(true, RETIRED)));
    let notify = format!("{winlogon}\\Notify");
    for name in open("HKLM", &notify, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        let path = format!("{notify}\\{name}");
        let library = text_of("HKLM", &path, KEY_WOW64_64KEY, "DLLName");
        let found = finder.library(&library, false);
        new.push(Item::fixed(&shown(&path, ""), &name, format!("Notify \\ {name}"), library, found, LOGON).ignored(true, RETIRED));
    }
    new.extend(program("HKLM", &format!("{CURRENT}\\Policies\\System"), VIEWS[0], "Shell", finder, LOGON).map(|item| own(item, "HKLM").note("por política")));
    for view in VIEWS {
        new.extend(program("HKLM", "SOFTWARE\\Microsoft\\Command Processor", view, "AutoRun", finder, "A cada prompt de comando").map(|item| own(item, "HKLM")));
    }
    new.extend(of_account("HKCU", finder).into_iter().map(|item| own(item, "HKCU")));
    new.extend(reopened());
    add_group(data, items, &["Sistema"], "Logon do Windows — shell, scripts e proteção de tela", new);
}

/// Quem desenha as opções da tela de entrada, e vê o que se digita nela.
fn credentials(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for (key_name, kind) in [("Credential Providers", "provedor de credenciais"), ("Credential Provider Filters", "filtro de provedores"), ("PLAP Providers", "conexão antes do logon")] {
        let path = format!("{CURRENT}\\Authentication\\{key_name}");
        for clsid in open("HKLM", &path, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{path}\\{clsid}");
            let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
            let item = class_item(format!("fixo||{}|{kind}", shown(&path, "")), &key.text(""), &clsid, KEY_WOW64_64KEY, finder, ENTRY);
            out.push(item.note(kind).changed(key.written()).ignored(key.dword("Disabled") == Some(1), "Desativado"));
        }
    }
    out
}

/// DLLs carregadas em todo programa com janela.
fn injected(finder: &Finder) -> Vec<Item> {
    let secure = open("HKLM", &format!("{CONTROL}\\SecureBoot\\State"), KEY_WOW64_64KEY).and_then(|key| key.dword("UEFISecureBootEnabled")) == Some(1);
    let path = format!("{NT}\\Windows");
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        let Some(key) = open("HKLM", &path, view) else { continue };
        // Desligada de fábrica desde o Windows 7; com a inicialização segura, nem ligada vale.
        let on = key.dword("LoadAppInit_DLLs").unwrap_or(0) != 0;
        let signed = key.dword("RequireSignedAppInit_DLLs") == Some(1);
        for library in key.text("AppInit_DLLs").split([',', ' ']).filter(|name| !name.is_empty()) {
            let item = Item::fixed(&shown(&path, node), &format!("{node}{library}"), library, library, finder.library(library, !node.is_empty()), "Em cada programa com janela");
            let item = item.ignored(!on, "Lista desligada (LoadAppInit_DLLs)").ignored(on && secure, "Ignorada pela inicialização segura");
            out.push(bits(item, node).note(if signed { "só se for assinada" } else { "" }).changed_by(key.written()));
        }
    }
    out
}

/// DLLs carregadas em todo programa que inicia outro.
fn certified(finder: &Finder) -> Vec<Item> {
    let path = format!("{CONTROL}\\Session Manager\\AppCertDlls");
    let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { return Vec::new() };
    let values = key.values().into_iter().map(|(name, kind, bytes)| (name, reg_text(kind, &bytes))).filter(|(_, library)| !library.is_empty());
    values.map(|(name, library)| Item::fixed(&shown(&path, ""), &name, name.as_str(), library.as_str(), finder.library(&library, false), "Em cada programa que inicia outro").changed_by(key.written())).collect()
}

/// Active Setup: roda uma vez por conta, no primeiro logon depois de instalado.
fn active_setup(finder: &Finder) -> Vec<Item> {
    let setup = "SOFTWARE\\Microsoft\\Active Setup\\Installed Components";
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        for component in open("HKLM", setup, view).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{setup}\\{component}");
            let Some(key) = open("HKLM", &path, view) else { continue };
            let command = key.text("StubPath");
            if command.trim().is_empty() {
                continue;
            }
            let title = Some(key.text("")).filter(|title| !title.is_empty()).unwrap_or_else(|| component.clone());
            let found = finder.program(&command);
            let item = Item::fixed(&shown(&path, node), &format!("{node}{component}"), title, command, found, "No primeiro logon de cada conta").changed(key.written());
            // IsInstalled = 0: o Windows pula o componente.
            out.push(bits(item, node).ignored(key.dword("IsInstalled") == Some(0), "Não instalado"));
        }
    }
    out
}

/// Um número do registro: DWORD, ou um texto como "0x200".
fn number(key: &crate::sections::Key, name: &str) -> u32 {
    let text = || {
        let text = key.text(name);
        match text.trim().to_lowercase().strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => text.trim().parse().ok(),
        }
    };
    key.dword(name).or_else(text).unwrap_or(0)
}

/// Depuradores de imagem: o programa citado roda no lugar do executável.
fn debuggers(finder: &Finder) -> Vec<Item> {
    /// `GlobalFlag`: liga o verificador de aplicativos, que carrega as `VerifierDlls`.
    const VERIFIER: u32 = 0x100;
    let options = format!("{NT}\\Image File Execution Options");
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        for image in open("HKLM", &options, view).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{options}\\{image}");
            let Some(key) = open("HKLM", &path, view) else { continue };
            let debugger = |key: &crate::sections::Key, path: &str, note: String| {
                let command = Some(key.text("Debugger")).filter(|command| !command.trim().is_empty())?;
                let found = finder.program(&command);
                Some(bits(Item::fixed(&shown(path, node), &format!("{node}{path}"), image.as_str(), command, found, "No lugar do programa").changed(key.written()), node).note(note))
            };
            out.extend(debugger(&key, &path, String::new()));
            // Com um filtro, cada subchave vale só para um caminho.
            if key.dword("UseFilter") == Some(1) {
                for filter in key.subkeys() {
                    let path = format!("{path}\\{filter}");
                    let Some(key) = open("HKLM", &path, view) else { continue };
                    let only = key.text("FilterFullPath");
                    out.extend(debugger(&key, &path, format!("só para {only}")));
                }
            }
            let on = number(&key, "GlobalFlag") & VERIFIER != 0;
            for library in key.text("VerifierDlls").split_whitespace() {
                let item = Item::fixed(&shown(&path, node), &format!("{node}{path}{library}"), image.as_str(), library, finder.library(library, !node.is_empty()), "Dentro do programa").changed(key.written());
                out.push(bits(item, node).note("DLL de verificação").ignored(!on, "Verificador desligado"));
            }
        }
    }
    out
}

/// O que roda quando um programa termina ou trava.
fn endings(finder: &Finder) -> Vec<Item> {
    /// `GlobalFlag`: vigia quem encerra o programa; sem ele a lista não vale.
    const MONITORED: u32 = 0x200;
    let mut out = Vec::new();
    for view in VIEWS {
        let list = format!("{NT}\\SilentProcessExit");
        for image in open("HKLM", &list, view.0).map(|key| key.subkeys()).unwrap_or_default() {
            let on = open("HKLM", &format!("{NT}\\Image File Execution Options\\{image}"), view.0).is_some_and(|key| number(&key, "GlobalFlag") & MONITORED != 0);
            let item = program("HKLM", &format!("{list}\\{image}"), view, "MonitorProcess", finder, "Quando o programa termina");
            out.extend(item.map(|item| Item { name: image.clone(), ..item.ignored(!on, "Vigia desligada") }));
        }
        let path = format!("{NT}\\AeDebug");
        let asks = text_of("HKLM", &path, view.0, "Auto").trim() == "0";
        out.extend(program("HKLM", &path, view, "Debugger", finder, "Quando um programa trava").map(|item| item.note(if asks { "pergunta antes" } else { "" })));
    }
    out
}

/// O que o gerenciador de sessão e o de serviços rodam antes do logon.
fn session(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    let path = format!("{CONTROL}\\Session Manager");
    if let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) {
        for value in ["BootExecute", "SetupExecute", "Execute", "S0InitialCommand"] {
            let Some((kind, bytes)) = key.value(value) else { continue };
            for (i, command) in reg_list(kind, &bytes).into_iter().enumerate() {
                // "autocheck autochk *": o programa é a segunda palavra.
                let found = finder.program(command.strip_prefix("autocheck ").unwrap_or(&command));
                out.push(Item::fixed(&shown(&path, ""), &format!("{value}{i}"), value, command, found, BOOT).changed_by(key.written()));
            }
        }
    }
    out.extend(program("HKLM", &format!("{CONTROL}\\SafeBoot"), VIEWS[0], "AlternateShell", finder, "No modo de segurança com prompt de comando"));
    out.extend(program("HKLM", &format!("{CONTROL}\\BootVerificationProgram"), VIEWS[0], "ImagePath", finder, BOOT));
    out.extend(program("HKLM", CONTROL, VIEWS[0], "ServiceControlManagerExtension", finder, BOOT));
    let setup = open("HKLM", "SYSTEM\\Setup", KEY_WOW64_64KEY).and_then(|key| key.dword("SetupType")).unwrap_or(0);
    out.extend(program("HKLM", "SYSTEM\\Setup", VIEWS[0], "CmdLine", finder, BOOT).map(|item| item.ignored(setup == 0, "Só durante a instalação")));
    out
}

/// Pacotes que a LSA carrega: veem senhas e logons.
fn security(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for (key_name, values) in [("Lsa", &["Authentication Packages", "Notification Packages", "Security Packages"][..]), ("Lsa\\OSConfig", &["Security Packages"][..]), ("SecurityProviders", &["SecurityProviders"][..])] {
        let path = format!("{CONTROL}\\{key_name}");
        let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
        for value in values {
            let Some((kind, bytes)) = key.value(value) else { continue };
            // Uma lista de textos, ou um só com vírgulas.
            let packages: Vec<String> = reg_list(kind, &bytes).iter().flat_map(|text| text.split(',')).map(|name| name.trim().trim_matches('"').to_string()).filter(|name| !name.is_empty()).collect();
            for package in packages {
                let found = finder.library(&package, false);
                out.push(Item::fixed(&shown(&path, ""), &format!("{key_name}{value}{package}"), package.as_str(), package.as_str(), found, BOOT).note(*value).changed_by(key.written()));
            }
        }
    }
    out
}

/// Os provedores de rede: recebem o nome e a senha no logon.
fn network(finder: &Finder) -> Vec<Item> {
    let order = text_of("HKLM", &format!("{CONTROL}\\NetworkProvider\\Order"), KEY_WOW64_64KEY, "ProviderOrder");
    let mut out = Vec::new();
    for (place, service) in order.split(',').map(str::trim).filter(|name| !name.is_empty()).enumerate() {
        let path = format!("{SERVICES}\\{service}\\NetworkProvider");
        let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
        let library = key.text("ProviderPath");
        let name = Some(key.text("Name")).filter(|name| !name.is_empty()).unwrap_or_else(|| service.to_string());
        let found = finder.library(&library, false);
        out.push(Item::fixed(&shown(&path, ""), service, name, library, found, LOGON).note(format!("posição {} na ordem", place + 1)).note(service).changed(key.written()));
    }
    out
}

/// As etapas em que a diretiva de grupo roda scripts, e quando cada uma é.
const STAGES: [(&str, &str); 4] = [("Startup", BOOT), ("Shutdown", "Ao desligar"), ("Logon", LOGON), ("Logoff", "Ao sair da conta")];

/// Scripts de inicialização, logon, logoff e desligamento, e as extensões da diretiva.
fn policy(finder: &Finder) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    let roots = [format!("{CURRENT}\\Group Policy\\Scripts"), format!("{CURRENT}\\Group Policy\\State\\Machine\\Scripts"), "SOFTWARE\\Policies\\Microsoft\\Windows\\System\\Scripts".to_string()];
    for label in ["HKLM", "HKCU"] {
        for root in &roots {
            for (stage, when) in STAGES {
                let list = format!("{root}\\{stage}");
                for number in open(label, &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
                    let list = format!("{list}\\{number}");
                    let Some(policy) = open(label, &list, KEY_WOW64_64KEY) else { continue };
                    let (folder, name) = (policy.text("FileSysPath"), policy.text("DisplayName"));
                    for script in policy.subkeys() {
                        let path = format!("{list}\\{script}");
                        let Some(key) = open(label, &path, KEY_WOW64_64KEY) else { continue };
                        let (file, arguments) = (key.text("Script"), key.text("Parameters"));
                        if file.is_empty() {
                            continue;
                        }
                        // Sem pasta, o script está na da própria diretiva.
                        let whole = if file.contains('\\') || folder.is_empty() { file.clone() } else { format!("{folder}\\Scripts\\{stage}\\{file}") };
                        let command = format!("{whole} {arguments}").trim().to_string();
                        // O Windows guarda a mesma lista em mais de uma chave.
                        if out.iter().any(|item| item.when == when && item.command == command) {
                            continue;
                        }
                        let found = finder.program(&format!("\"{whole}\""));
                        let item = Item::fixed(&person::shown(label, &path), &format!("{stage}{number}{script}"), file, command, found, when).changed(key.written());
                        out.push(own(item, label).note(if name.is_empty() { String::new() } else { format!("diretiva: {name}") }));
                    }
                }
            }
        }
    }
    let list = format!("{NT}\\Winlogon\\GPExtensions");
    for id in open("HKLM", &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        let path = format!("{list}\\{id}");
        let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
        let library = key.text("DllName");
        if library.is_empty() {
            continue;
        }
        // O nome pode ser só uma referência a um texto da DLL.
        let title = Some(key.text("")).filter(|title| !title.is_empty() && !title.starts_with('@')).unwrap_or_else(|| id.clone());
        let found = finder.library(&library, false);
        out.push(Item::fixed(&shown(&path, ""), &id, title, library, found, "Ao aplicar a diretiva de grupo").note("extensão da diretiva").changed(key.written()));
    }
    out
}

/// As DLLs que o serviço de impressão carrega.
fn printing(finder: &Finder, key_name: &str, value: &str) -> Vec<Item> {
    let list = format!("{CONTROL}\\Print\\{key_name}");
    let mut out = Vec::new();
    for name in open("HKLM", &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        let path = format!("{list}\\{name}");
        let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
        let library = key.text(value);
        if !library.is_empty() {
            let found = finder.library(&library, false);
            out.push(Item::fixed(&shown(&path, ""), &name, name.as_str(), library, found, PRINTING).changed(key.written()));
        }
    }
    out
}

fn print_processors(finder: &Finder) -> Vec<Item> {
    // As das outras arquiteturas só são guardadas para quem usa a impressora pela rede.
    let environment = match text_of("HKLM", &format!("{CONTROL}\\Session Manager\\Environment"), KEY_WOW64_64KEY, "PROCESSOR_ARCHITECTURE").to_uppercase().as_str() {
        "AMD64" => "Windows x64",
        "ARM64" => "Windows ARM64",
        _ => "Windows NT x86",
    };
    let base = format!("{CONTROL}\\Print\\Environments\\{environment}");
    let folder = text_of("HKLM", &base, KEY_WOW64_64KEY, "Directory");
    let list = format!("{base}\\Print Processors");
    let mut out = Vec::new();
    for name in open("HKLM", &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        let path = format!("{list}\\{name}");
        let library = text_of("HKLM", &path, KEY_WOW64_64KEY, "Driver");
        if !library.is_empty() {
            // Sem saber a pasta, não se diz que o arquivo falta.
            let found = if folder.is_empty() { Found::default() } else { finder.library(&format!("{}\\System32\\spool\\prtprocs\\{folder}\\{library}", finder.windows), false) };
            out.push(Item::fixed(&shown(&path, ""), &name, name.as_str(), library, found, PRINTING).note(environment));
        }
    }
    out
}

fn time(finder: &Finder) -> Vec<Item> {
    let list = format!("{SERVICES}\\W32Time\\TimeProviders");
    let mut out = Vec::new();
    for name in open("HKLM", &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        let path = format!("{list}\\{name}");
        let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
        let library = key.text("DllName");
        if !library.is_empty() {
            let found = finder.library(&library, false);
            let item = Item::fixed(&shown(&path, ""), &name, name.as_str(), library, found, "Com o serviço de hora do Windows").changed(key.written());
            out.push(item.ignored(key.dword("Enabled") == Some(0), "Desativado"));
        }
    }
    out
}

/// O que roda ao abrir uma sessão da Área de Trabalho Remota.
fn remote(finder: &Finder) -> Vec<Item> {
    const WHEN: &str = "Ao conectar à sessão";
    let server = format!("{CONTROL}\\Terminal Server");
    let mut out = Vec::new();
    let path = format!("{server}\\Wds\\rdpwd");
    for name in text_of("HKLM", &path, KEY_WOW64_64KEY, "StartupPrograms").split(',').map(str::trim).filter(|name| !name.is_empty()) {
        out.push(Item::fixed(&shown(&path, ""), name, name, name, finder.program(name), WHEN));
    }
    out.extend(program("HKLM", &format!("{server}\\WinStations\\RDP-Tcp"), VIEWS[0], "InitialProgram", finder, WHEN));
    out
}

// --- Associações dos arquivos executáveis -------------------------------------------

/// O tipo e o comando de abrir com que o Windows vem.
const NORMAL: [(&str, &str, &str); 7] = [
    (".exe", "exefile", "\"%1\" %*"),
    (".com", "comfile", "\"%1\" %*"),
    (".bat", "batfile", "\"%1\" %*"),
    (".cmd", "cmdfile", "\"%1\" %*"),
    (".pif", "piffile", "\"%1\" %*"),
    (".scr", "scrfile", "\"%1\" /S"),
    (".reg", "regfile", "regedit.exe \"%1\""),
];

/// O comando é o de fábrica? As aspas, os espaços e a pasta do editor variam entre versões.
fn ordinary(command: &str, normal: &str) -> bool {
    let plain = |text: &str| text.chars().filter(|c| !c.is_whitespace() && *c != '"').collect::<String>().to_lowercase().replace("%systemroot%\\", "").replace("c:\\windows\\", "");
    plain(command) == plain(normal)
}

/// Quem abre um `.exe`: trocado, o programa posto ali roda junto de todos os outros.
fn associations(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for (extension, kind, normal) in NORMAL {
        // O que a conta tem vem antes do que é de todos.
        let first = |path: &str| ["HKCU", "HKLM"].into_iter().map(|label| (label, text_of(label, path, KEY_WOW64_64KEY, ""))).find(|(_, text)| !text.is_empty());
        let choice = text_of("HKCU", &format!("{CURRENT}\\Explorer\\FileExts\\{extension}\\UserChoice"), KEY_WOW64_64KEY, "ProgId");
        let (_, class) = if choice.is_empty() { first(&format!("SOFTWARE\\Classes\\{extension}")).unwrap_or(("", String::new())) } else { ("", choice) };
        if class.is_empty() {
            continue;
        }
        let path = format!("SOFTWARE\\Classes\\{class}\\shell\\open\\command");
        let Some((label, command)) = first(&path) else { continue };
        let normal = class.eq_ignore_ascii_case(kind) && ordinary(&command, normal);
        let found = if normal || command.trim_start_matches('"').starts_with('%') { Found::default() } else { finder.program(&command) };
        let mut item = Item::fixed(&person::shown(label, &path), extension, extension, command, found, "Ao abrir um arquivo deste tipo").note(class);
        item.state = if normal { "Original do Windows" } else { "Alterada" }.to_string();
        out.push(item);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caminho_no_editor() {
        assert_eq!(shown("SOFTWARE\\A\\B", "WOW6432Node\\"), "HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\A\\B");
        assert_eq!(shown("SOFTWARE\\A", ""), "HKEY_LOCAL_MACHINE\\SOFTWARE\\A");
        assert_eq!(shown("SYSTEM\\Setup", "WOW6432Node\\"), "HKEY_LOCAL_MACHINE\\SYSTEM\\Setup");
    }

    #[test]
    fn associacao_de_fabrica_ou_trocada() {
        assert!(ordinary("\"%1\" %*", "\"%1\" %*"));
        assert!(ordinary("%SystemRoot%\\regedit.exe \"%1\"", "regedit.exe \"%1\""));
        assert!(ordinary("\"regedit.exe\" \"%1\"", "regedit.exe \"%1\""));
        assert!(!ordinary("C:\\x.exe \"%1\" %*", "\"%1\" %*"));
        assert!(!ordinary("", "\"%1\" %*"));
    }
}
