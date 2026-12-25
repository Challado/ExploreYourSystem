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
    const INTEL_ONLY: [&str; 7] = ["Meltdown", "Foreshadow (L1TF)", "MDS (ZombieLoad)", "TAA (TSX)", "Dados parados de E/S (MMIO)", "Downfall (GDS)", "Sobras de registradores (RFDS)"];
    const AMD_ONLY: [&str; 2] = ["Inception (SRSO)", "Sobra da divisão por zero"];
    for l in &mut lines {
        if (if amd { &INTEL_ONLY[..] } else { &AMD_ONLY[..] }).contains(&l.item.as_str()) {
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
        let safe = bit(shadow, 5) && !bit(shadow, 4) || control.is_some_and(|[_, b]| bit(b, 11) && bit(b, 12));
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

/// O segundo número traz também as falhas de 2022 em diante, cada uma com um bit "sei dizer" e
/// o estado ao lado: 0 sem correção no processador, 1 desligada, 2 imune, 3 ou 4 protegido.
fn newer(b: u32) -> Vec<Line> {
    let mut out = Vec::new();
    for (name, told, at, width, why) in [
        ("Confusão de saltos (Retbleed)", 10, 8, 2, "um salto do código era tomado por outro"),
        ("Downfall (GDS)", 13, 14, 3, "um programa lia registradores vetoriais de outro, nos Intel"),
        ("Inception (SRSO)", 17, 18, 2, "o processador adivinhava o retorno de uma função errada, nos AMD"),
        ("Sobras de registradores (RFDS)", 22, 23, 2, "sobras de dados nos núcleos de eficiência da Intel"),
    ] {
        if b >> told & 1 != 0 {
            let state = match b >> at & ((1 << width) - 1) {
                0 => OLD,
                1 => OFF,
                2 => SAFE,
                3 | 4 => ON,
                _ => continue,
            };
            out.push(line(name, state, why));
        }
    }
    if b >> 20 & 1 != 0 {
        out.push(line("Sobra da divisão por zero", if b >> 21 & 1 != 0 { ON } else { SAFE }, "o resultado de uma divisão de outro programa ficava à vista, nos AMD Zen"));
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
    let (running, asked) = (numbers("SecurityServicesRunning"), numbers("SecurityServicesConfigured"));
    // Pedido e parado é outra coisa que desligado: falta algo no computador.
    let service = |name: &str, number: u32, why: &'static str| line(name, if running.contains(&number) { "Sim" } else if asked.contains(&number) { "Pedida, mas não está rodando" } else { "Não" }, why);
    let mut out = vec![
        line("Segurança por virtualização (VBS)", state, "uma parte do Windows roda isolada do resto"),
        service("Senhas isoladas (Credential Guard)", 1, "nem um administrador as lê da memória"),
        service("Partida protegida (System Guard)", 3, "o que o BIOS carregou é medido de novo"),
    ];
    // Os que só os Windows novos conhecem aparecem quando ele os cita.
    for (name, number, why) in [
        ("BIOS vigiado (SMM)", 4, "o Windows confere o que o BIOS faz às escondidas dele"),
        ("Pilhas do núcleo protegidas", 5, "o endereço de retorno de cada função é conferido pelo processador"),
        ("Pilhas do núcleo protegidas, só anotando", 6, "avisa do que barraria, sem barrar"),
        ("Tradução de endereços vigiada (HVPT)", 7, "um driver não troca o lugar da memória do Windows"),
    ] {
        if running.contains(&number) || asked.contains(&number) {
            out.push(service(name, number, why));
        }
    }
    out
}

/// A prevenção de execução de dados, de 0 a 3.
fn execution(policy: u32) -> Option<Line> {
    let value = ["Desligada", "Ligada para todos", "Só para o Windows", "Todos, menos os escolhidos"].get(policy as usize)?;
    Some(line("Prevenção de execução de dados (DEP)", value, "quais programas o Windows impede de executar dados"))
}

pub fn lines(amd: bool, guest: bool) -> Vec<Line> {
    let mut out = corrected(flaws(ask(196, [0; 2], 4).map(|raw| raw[0]), ask(201, [0; 2], 8).or_else(|| ask(201, [0; 2], 4))), amd, guest);
    if let Some([_, b]) = ask(201, [0; 2], 8) {
        out.extend(corrected(newer(b), amd, guest));
    }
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
        // Retbleed protegido, GDS travado pelo BIOS, SRSO desligado, RFDS imune e a divisão protegida.
        let late = newer(3 << 8 | 1 << 10 | 1 << 13 | 4 << 14 | 1 << 17 | 1 << 18 | 1 << 20 | 1 << 21 | 1 << 22 | 2 << 23);
        assert_eq!(late.iter().map(|l| l.value.as_str()).collect::<Vec<_>>(), [ON, ON, OFF, SAFE, ON]);
        // Num processador da outra marca, a falha não existe, diga o Windows o que disser.
        assert_eq!([true, false].map(|amd| corrected(newer(1 << 13 | 1 << 17), amd, false).into_iter().map(|l| l.value).collect::<Vec<_>>()), [[SAFE, OLD], [OLD, SAFE]]);
        assert!(newer(0).is_empty());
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
