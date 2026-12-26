//! As proteções do próprio Windows, pelo que está valendo agora: o registro diz só o que
//! foi pedido, e o firmware pode não ter deixado. E a auditoria.

use windows::Win32::Foundation::{CloseHandle, GetLastError};
use windows::Win32::Security::Authentication::Identity::{AUDIT_POLICY_INFORMATION, AuditEnumerateCategories, AuditEnumerateSubCategories, AuditFree, AuditLookupCategoryNameW, AuditLookupSubCategoryNameW, AuditQuerySystemPolicy};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::core::{GUID, PWSTR};

use super::{AUDIT, CONTROL, SYSTEM, switch};
use crate::facts::{Entry, Line, field, line, local, number, under, yes_no};

const GUARD: &str = r"SYSTEM\CurrentControlSet\Control\DeviceGuard";

fn numbers(text: &str) -> Vec<u32> {
    text.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse().ok()).collect()
}

/// `status` e `running`: o que está valendo; `asked`: o que o registro pede.
fn virtual_guard(status: Option<u32>, asked: Option<u32>) -> (&'static str, &'static str) {
    match (status, asked) {
        (Some(2), _) => ("Ativado", ""),
        (Some(_), Some(1..)) => ("Desativado", "configurada, mas não está em execução: a virtualização pode estar desligada no BIOS"),
        (Some(1), _) => ("Desativado", "ligada, mas não está em execução"),
        (Some(_), _) => ("Desativado", ""),
        (None, _) => ("Não informado", ""),
    }
}

fn virtualization() -> (Vec<Line>, Vec<Line>) {
    let found = crate::wmi::query(r"root\Microsoft\Windows\DeviceGuard", "SELECT * FROM Win32_DeviceGuard", 1).ok().and_then(|rows| rows.into_iter().next());
    let status = found.as_ref().and_then(|row| numbers(field(row, "VirtualizationBasedSecurityStatus")).first().copied());
    let running = found.as_ref().map(|row| numbers(field(row, "SecurityServicesRunning")));
    let (vbs, note) = virtual_guard(status, number(GUARD, "EnableVirtualizationBasedSecurity"));
    let on = |service: u32| running.as_ref().map(|list| if list.contains(&service) { 2 } else { 0 });
    let (memory, why) = virtual_guard(on(2), number(&format!(r"{GUARD}\Scenarios\HypervisorEnforcedCodeIntegrity"), "Enabled"));
    let (secrets, reason) = virtual_guard(on(1), None);
    let status = |name: &str| found.as_ref().and_then(|row| numbers(field(row, name)).first().copied());
    let control = vec![
        line("Drivers (WDAC)", enforced(status("CodeIntegrityPolicyEnforcementStatus")), "só abre os drivers que a regra aceita; o bloqueio dos que têm falhas conhecidas também conta"),
        line("Programas (WDAC)", enforced(status("UsermodeCodeIntegrityPolicyEnforcementStatus")), "só abre os programas que a regra aceita"),
    ];
    let lines = vec![
        line("Segurança baseada em virtualização", vbs, note),
        line("Integridade da memória (isolamento de núcleo)", memory, why).alert(memory == "Desativado"),
        line("Senhas isoladas (Credential Guard)", secrets, reason),
    ];
    (lines, control)
}

/// `CodeIntegrityPolicyEnforcementStatus`; `None`: antes do Windows 10 1703 não se sabe.
fn enforced(status: Option<u32>) -> &'static str {
    match status {
        Some(0) => "Desativado",
        Some(1) => "Só anota, sem bloquear",
        Some(2) => "Ativado",
        _ => "Não informado",
    }
}

/// As regras do AppLocker, uma linha por tipo de arquivo que tem alguma.
fn applocker() -> Vec<Line> {
    const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\SrpV2";
    const KINDS: [(&str, &str); 5] = [("Exe", "Executáveis (AppLocker)"), ("Dll", "DLLs (AppLocker)"), ("Msi", "Instaladores (AppLocker)"), ("Script", "Scripts (AppLocker)"), ("Appx", "Aplicativos da Loja (AppLocker)")];
    // Sem o serviço dele, as regras ficam escritas e não valem.
    let stopped = number(r"SYSTEM\CurrentControlSet\Services\AppIDSvc", "Start") == Some(4);
    let mut out = Vec::new();
    for (kind, label) in KINDS {
        let Some(key) = local(&format!("{POLICY}\\{kind}")) else { continue };
        let rules = key.subkeys().len();
        if rules > 0 {
            let value = if key.dword("EnforcementMode") == Some(0) { "Só anota, sem bloquear" } else { "Ativado" };
            out.push(line(label, if stopped { "Desativado" } else { value }, if stopped { "o serviço que aplica as regras está desativado".to_string() } else { format!("{rules} regras") }));
        }
    }
    if out.is_empty() {
        out.push(line("AppLocker", "Nenhuma regra", ""));
    }
    out
}

/// O Windows guarda a senha de quem entrou, legível, para sites antigos? Do 8.1 em diante só
/// se alguém mandar; antes, sempre que ninguém proibir.
fn clear_passwords(told: Option<u32>, version: (u32, u32)) -> bool {
    told.map_or(version < (6, 3), |value| value != 0)
}

/// O processo que guarda as senhas de quem entrou, e a proteção que ele tem agora.
fn credentials() -> Line {
    const NAME: &str = "Proteção do processo das senhas (LSA)";
    let mut pid = None;
    unsafe {
        if let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(list, &mut entry).is_ok();
            while more {
                let name = String::from_utf16_lossy(&entry.szExeFile[..entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)]);
                if name.eq_ignore_ascii_case("lsass.exe") {
                    pid = Some(entry.th32ProcessID);
                    break;
                }
                more = Process32NextW(list, &mut entry).is_ok();
            }
            let _ = CloseHandle(list);
        }
    }
    let asked = matches!(number(r"SYSTEM\CurrentControlSet\Control\Lsa", "RunAsPPL"), Some(1 | 2));
    let level = pid.map_or("", |pid| crate::actions::platform(pid).protection);
    let (value, detail) = match level {
        "LSA (leve)" => ("Ativado", ""),
        "Nenhuma" if asked => ("Desativado", "configurada, vale a partir da próxima partida"),
        "Nenhuma" => ("Desativado", "um administrador consegue ler as senhas da memória"),
        // O Windows 7 não tem esta proteção.
        _ if crate::compat::version() < (6, 3) => ("Ausente", "só do Windows 8.1 em diante"),
        _ if asked => ("Não informado", "está configurada, mas o Windows não disse se vale"),
        _ => ("Não informado", ""),
    };
    line(NAME, value, detail)
}

pub fn system() -> Vec<Entry> {
    let boot = number(r"SYSTEM\CurrentControlSet\Control\SecureBoot\State", "UEFISecureBootEnabled");
    let mut out = vec![line("Inicialização Segura (Secure Boot)", switch(boot), if boot.is_none() { "o Windows foi iniciado pelo BIOS antigo, que não a tem" } else { "" }).alert(boot == Some(0))];
    let (virtualization, mut control) = virtualization();
    out.extend(virtualization);
    out.push(credentials());
    let clear = clear_passwords(number(r"SYSTEM\CurrentControlSet\Control\SecurityProviders\WDigest", "UseLogonCredential"), crate::compat::version());
    out.push(line("Senhas em claro na memória (WDigest)", yes_no(clear), "um administrador consegue lê-las").alert(clear));
    let (drivers, note) = match number(r"SYSTEM\CurrentControlSet\Control\CI\Config", "VulnerableDriverBlocklistEnable") {
        Some(0) => ("Desativado", ""),
        Some(_) => ("Ativado", ""),
        None => ("Padrão do Windows", "do Windows 11 de 2022 em diante, ligado de fábrica"),
    };
    out.push(line("Bloqueio de drivers com falhas conhecidas", drivers, note).alert(drivers == "Desativado"));
    let smart = match number(r"SYSTEM\CurrentControlSet\Control\CI\Policy", "VerifiedAndReputablePolicyState") {
        Some(0) => "Desativado",
        Some(1) => "Ativado",
        Some(2) => "Em avaliação",
        _ => "",
    };
    out.push(line("Controle Inteligente de Aplicativos", smart, "só abre programas assinados ou conhecidos"));
    let developer = number(r"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock", "AllowDevelopmentWithoutDevLicense");
    out.push(line("Modo de desenvolvedor", if developer == Some(1) { "Ativado" } else { "Desativado" }, "aceita aplicativos de fora da loja, sem assinatura conhecida"));
    control.extend(applocker());
    let mut out = under(SYSTEM, out);
    out.extend(under(CONTROL, control));
    out
}

// --- Auditoria -------------------------------------------------------------------------

/// O que se anota: 1 = o que deu certo, 2 = o que falhou.
fn audited(flags: u32) -> &'static str {
    match flags & 3 {
        1 => "O que deu certo",
        2 => "O que falhou",
        3 => "Tudo",
        _ => "Nada",
    }
}

/// O nome que o Windows dá, no idioma dele.
unsafe fn named(ask: impl Fn(*mut PWSTR) -> u8) -> String {
    let mut name = PWSTR::null();
    if ask(&mut name) == 0 || name.is_null() {
        return String::new();
    }
    unsafe {
        let text = name.to_string().unwrap_or_default();
        AuditFree(name.0 as *const _);
        text
    }
}

unsafe fn guids(ask: impl Fn(*mut *mut GUID, *mut u32) -> u8) -> Vec<GUID> {
    let (mut list, mut count) = (std::ptr::null_mut(), 0);
    if ask(&mut list, &mut count) == 0 || list.is_null() {
        return Vec::new();
    }
    unsafe {
        let out = std::slice::from_raw_parts(list, count as usize).to_vec();
        AuditFree(list as *const _);
        out
    }
}

pub fn audit() -> Vec<Entry> {
    if !crate::compat::real_windows() {
        return under(AUDIT, [line("Auditoria", "Não foi possível consultar", "")]);
    }
    crate::elevate::enable_privilege(windows::Win32::Security::SE_SECURITY_NAME);
    let mut out = Vec::new();
    // SAFETY: cada lista que o Windows devolve é copiada e solta na hora.
    unsafe {
        for category in guids(|list, count| AuditEnumerateCategories(list, count)) {
            let group = named(|name| AuditLookupCategoryNameW(&category, name));
            let parts = guids(|list, count| AuditEnumerateSubCategories(Some(&category), 0, list, count));
            let mut policy: *mut AUDIT_POLICY_INFORMATION = std::ptr::null_mut();
            if parts.is_empty() {
                continue;
            }
            if AuditQuerySystemPolicy(&parts, &mut policy) == 0 || policy.is_null() {
                let error = windows::core::HRESULT::from(GetLastError()).message();
                return under(AUDIT, [line("Auditoria", "Não foi possível consultar", error)]);
            }
            for one in std::slice::from_raw_parts(policy, parts.len()) {
                let name = named(|name| AuditLookupSubCategoryNameW(&one.AuditSubCategoryGuid, name));
                out.push(line(name, audited(one.AuditingInformation), "").inside(group.clone()));
            }
            AuditFree(policy as *const _);
        }
    }
    under(AUDIT, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_vale_e_o_que_foi_pedido() {
        assert_eq!(virtual_guard(Some(2), None), ("Ativado", ""));
        assert_eq!(virtual_guard(Some(0), Some(1)).0, "Desativado");
        assert!(virtual_guard(Some(0), Some(1)).1.starts_with("configurada"));
        assert_eq!((virtual_guard(Some(0), Some(0)), virtual_guard(None, Some(1)).0), (("Desativado", ""), "Não informado"));
        assert_eq!([(None, (6, 1)), (Some(0), (6, 1)), (None, (10, 0)), (Some(1), (10, 0))].map(|(told, version)| clear_passwords(told, version)), [true, false, false, true]);
        assert_eq!((enforced(Some(2)), enforced(None)), ("Ativado", "Não informado"));
        assert_eq!((numbers("1, 2"), numbers("")), (vec![1, 2], vec![]));
        assert_eq!([audited(0), audited(1), audited(2), audited(3), audited(4)], ["Nada", "O que deu certo", "O que falhou", "Tudo", "Nada"]);
    }
}
