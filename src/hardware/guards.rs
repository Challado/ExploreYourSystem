//! As proteções do processador e do Windows contra ataques: as falhas conhecidas do
//! projeto dos processadores, o isolamento por virtualização e a verificação do que
//! entra no kernel. Tudo o Windows já sabe: aqui só se pergunta e se interpreta.

use windows::Win32::System::SystemInformation::GetSystemDEPPolicy;

use super::{Line, line, yes_no};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buffer: *mut std::ffi::c_void, length: u32, returned: *mut u32) -> i32;
}

/// Uma resposta de até dois números de 32 bits; o que não veio fica em zero.
fn ask(class: u32, seed: [u32; 2], length: u32) -> Option<[u32; 2]> {
    let mut out = seed;
    let mut returned = 0;
    // SAFETY: `length` nunca passa do tamanho de `out`.
    (unsafe { NtQuerySystemInformation(class, out.as_mut_ptr().cast(), length.min(8), &mut returned) } >= 0).then_some(out)
}

const SAFE: &str = "Não afetado";
const ON: &str = "Protegido";
const OPEN: &str = "Sem proteção";
const OFF: &str = "Desligada por configuração";
const OLD: &str = "Falta uma atualização do BIOS";
const UNKNOWN: &str = "não informado";

/// O que o Windows não conta em `flaws`. Num AMD (ou Hygon) ele não marca que o MDS, o TAA e
/// o MMIO são falhas só da Intel. Numa máquina virtual, o que falta é o computador de fora
/// oferecer: não é o BIOS que se atualiza.
fn corrected(mut lines: Vec<Line>, amd: bool, guest: bool) -> Vec<Line> {
    const INTEL_ONLY: [&str; 5] = ["Meltdown", "Foreshadow (L1TF)", "MDS (ZombieLoad)", "TAA (TSX)", "Dados parados de E/S (MMIO)"];
    for l in &mut lines {
        if amd && INTEL_ONLY.contains(&l.item.as_str()) {
            l.value = SAFE.to_string();
        } else if guest && l.value == OLD {
            l.value = UNKNOWN.to_string();
        }
    }
    lines
}

/// `shadow`: SystemKernelVaShadowInformation; `control`: SystemSpeculationControlInformation.
fn flaws(shadow: Option<u32>, control: Option<[u32; 2]>) -> Vec<Line> {
    let mut out = Vec::new();
    let bit = |raw: u32, n: u32| raw >> n & 1 != 0;
    if let Some(shadow) = shadow {
        // O bit 5 diz que o 4 ("precisa") vale.
        let safe = bit(shadow, 5) && !bit(shadow, 4);
        out.push(line("Meltdown", if safe { SAFE } else if bit(shadow, 0) { ON } else { OPEN }, "um programa lia a memória do kernel; o Windows separa os endereços dele"));
        out.push(line("Foreshadow (L1TF)", if safe { SAFE } else if bit(shadow, 13) { ON } else { OPEN }, "lia o que estava no cache L1"));
    }
    let Some([a, b]) = control else { return out };
    // Um Windows sem as atualizações responde só com zeros.
    if a == 0 {
        return out;
    }
    let how = if bit(a, 16) { "pelo próprio processador (IBRS melhorado)" } else if bit(a, 14) { "pelo modo como o Windows foi compilado (retpoline)" } else { "o processador era enganado sobre o próximo salto do código" };
    out.push(line("Spectre 2 (BTI)", if bit(a, 0) { ON } else if bit(a, 1) { OFF } else if bit(a, 2) { OLD } else { OPEN }, how));
    let bypass = if bit(a, 8) && !bit(a, 12) {
        SAFE
    } else if bit(a, 10) {
        ON
    } else if bit(a, 9) {
        "Protegido quando o programa pede"
    } else {
        OLD
    };
    out.push(line("Spectre 4 (SSB)", bypass, "uma leitura passava na frente de uma gravação"));
    if bit(a, 26) {
        out.push(line("MDS (ZombieLoad)", if bit(a, 24) { SAFE } else if bit(a, 25) { ON } else { OPEN }, "sobras de dados nas filas internas do processador"));
        out.push(line("TAA (TSX)", if bit(a, 30) { SAFE } else if bit(a, 25) { ON } else { OPEN }, "o mesmo, pelas transações de memória"));
    }
    if bit(b, 4) {
        out.push(line("Dados parados de E/S (MMIO)", if b & 7 == 7 { SAFE } else if bit(b, 3) { ON } else { OPEN }, "o mesmo, pela conversa com os dispositivos"));
    }
    if b & (7 << 5) != 0 {
        out.push(line("Histórico de saltos (BHI)", if bit(b, 5) { ON } else if bit(b, 6) { OFF } else { OLD }, "uma variação do Spectre 2"));
    }
    out
}

/// SystemCodeIntegrityInformation: o que o kernel exige de um driver.
fn integrity(options: u32) -> Vec<Line> {
    let on = |mask: u32| options & mask != 0;
    let mut out = vec![line("Só drivers assinados", yes_no(on(1) && !on(2)), if on(2) { "o modo de teste está ligado: entra driver sem assinatura oficial" } else { "o kernel recusa os outros" })];
    out.push(line("Integridade da memória (HVCI)", yes_no(on(0x400)), "o código do kernel é conferido de fora dele, por virtualização"));
    out
}

fn device_guard() -> Vec<Line> {
    let rows = crate::wmi::query(r"root\Microsoft\Windows\DeviceGuard", "SELECT * FROM Win32_DeviceGuard", 1).unwrap_or_default();
    let Some(row) = rows.first() else { return Vec::new() };
    let numbers = |name: &str| -> Vec<u32> {
        let text = row.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value.as_str());
        text.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse().ok()).collect()
    };
    let state = match numbers("VirtualizationBasedSecurityStatus")[..] {
        [2] => "Ligada",
        [1] => "Ligada, mas não está rodando",
        [0] => "Desligada",
        _ => return Vec::new(),
    };
    let running = numbers("SecurityServicesRunning");
    vec![
        line("Segurança por virtualização (VBS)", state, "uma parte do Windows roda isolada do resto"),
        line("Senhas isoladas (Credential Guard)", yes_no(running.contains(&1)), "nem um administrador as lê da memória"),
        line("Partida protegida (System Guard)", yes_no(running.contains(&3)), "o que o BIOS carregou é medido de novo"),
    ]
}

/// A prevenção de execução de dados, de 0 a 3.
fn execution(policy: u32) -> Option<Line> {
    let value = ["Desligada", "Ligada para todos", "Só para o Windows", "Todos, menos os escolhidos"].get(policy as usize)?;
    Some(line("Prevenção de execução de dados (DEP)", value, "quais programas o Windows impede de executar dados"))
}

pub fn lines(amd: bool, guest: bool) -> Vec<Line> {
    let mut out = corrected(flaws(ask(196, [0; 2], 4).map(|raw| raw[0]), ask(201, [0; 2], 8).or_else(|| ask(201, [0; 2], 4))), amd, guest);
    out.extend(device_guard());
    if let Some([_, options]) = ask(103, [8, 0], 8) {
        out.extend(integrity(options));
    }
    out.extend(execution(unsafe { GetSystemDEPPolicy() }.0 as u32));
    // SystemDmaGuardPolicyInformation: um byte.
    if let Some([on, _]) = ask(202, [0; 2], 1) {
        out.push(line("Proteção contra acesso direto (DMA)", yes_no(on & 0xFF != 0), "um aparelho ligado por Thunderbolt ou PCI não lê a memória sem licença"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(lines: &[Line], name: &str) -> String {
        lines.iter().find(|l| l.item.starts_with(name)).map(|l| l.value.clone()).unwrap_or_default()
    }

    #[test]
    fn falhas_do_processador() {
        // Um processador novo: nada de Meltdown, IBRS melhorado, imune ao MDS e ao TAA.
        let new = flaws(Some(1 << 5), Some([1 | 1 << 8 | 1 << 9 | 1 << 12 | 1 << 16 | 1 << 24 | 1 << 26 | 1 << 30, 7 | 1 << 4 | 1 << 5]));
        assert_eq!(["Meltdown", "Foreshadow", "Spectre 2", "Spectre 4", "MDS", "TAA", "Dados", "Hist"].map(|name| value(&new, name)), [SAFE, SAFE, ON, "Protegido quando o programa pede", SAFE, SAFE, SAFE, ON]);
        // Um antigo com o Windows em dia e o BIOS não.
        let old = flaws(Some(1 | 1 << 4 | 1 << 5 | 1 << 13), Some([1 << 2, 1 << 7]));
        assert_eq!(["Meltdown", "Foreshadow", "Spectre 2", "Spectre 4", "MDS", "Hist"].map(|name| value(&old, name)), [ON, ON, OLD, OLD, "", OLD]);
        // Um AMD: o Windows não marca o MDS nem o MMIO como coisa de outro processador.
        let bare = || flaws(Some(1 << 5), Some([1 << 1 | 1 << 26 | 1 << 30, 1 << 4]));
        assert_eq!(["MDS", "Dados", "Spectre 4"].map(|name| value(&bare(), name)), [OPEN, OPEN, OLD]);
        assert_eq!(["MDS", "Dados", "Spectre 4"].map(|name| value(&corrected(bare(), true, false), name)), [SAFE, SAFE, OLD]);
        assert_eq!(["MDS", "Dados", "Spectre 4"].map(|name| value(&corrected(bare(), false, true), name)), [OPEN, OPEN, UNKNOWN]);
        assert!(flaws(None, None).is_empty() && flaws(None, Some([0, 0])).is_empty());
        assert_eq!(value(&integrity(3), "Só"), "Não");
        assert_eq!((value(&integrity(0x401), "Só"), value(&integrity(0x401), "Integ")), ("Sim".into(), "Sim".into()));
    }

    #[test]
    fn protecoes_desta_maquina() {
        for l in lines(false, false) {
            println!("{} = {} ({})", l.item, l.value, l.detail);
        }
    }
}
