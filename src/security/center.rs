//! O Centro de Segurança: os produtos que se declararam ao Windows e o veredito dele.

use super::CENTER;
use crate::facts::{Entry, field, joined, line, under};
use crate::sections::expand;
use crate::wmi;

/// O estado de um produto (`productState`): o quarto dígito diz se está ligado, o último
/// byte, se as definições estão em dia.
fn product_state(state: &str) -> Option<(&'static str, &'static str, bool)> {
    let state = state.parse::<u32>().ok()?;
    let (on, fine) = match state & 0xF000 {
        0x0000 => ("Desativado", false),
        0x1000 => ("Ativado", true),
        0x2000 => ("Suspenso por um tempo", false),
        0x3000 => ("Vencido", false),
        _ => return None,
    };
    let current = state & 0xFF == 0;
    Some((on, if current { "atualizado" } else { "desatualizado" }, fine && current))
}

/// O que o próprio Windows acha de cada proteção.
fn verdict(provider: u32) -> Option<(&'static str, bool)> {
    match crate::compat::security_health(provider)? {
        0 => Some(("Em ordem", false)),
        1 => Some(("Não é vigiado", false)),
        2 => Some(("Precisa de atenção", true)),
        3 => Some(("Suspenso por um tempo", true)),
        _ => None,
    }
}

pub fn products() -> Vec<Entry> {
    let mut out = Vec::new();
    for (class, kind, provider) in [("AntiVirusProduct", "Antivírus", 4), ("FirewallProduct", "Firewall", 1), ("AntiSpywareProduct", "Antispyware", 8)] {
        if let Some((value, alert)) = verdict(provider) {
            out.push(line(kind, value, "o que o Windows acha desta proteção").alert(alert));
        }
        match wmi::query(r"root\SecurityCenter2", &format!("SELECT * FROM {class}"), 32) {
            Ok(products) if products.is_empty() && class == "FirewallProduct" => out.push(line(kind, "Nenhum produto de terceiros", "vale o Firewall do Windows, abaixo")),
            Ok(products) if products.is_empty() => out.push(line(kind, "Nenhum produto registrado", "").alert(class == "AntiVirusProduct")),
            Ok(products) => {
                for product in &products {
                    let get = |name: &str| field(product, name);
                    let path = expand(get("pathToSignedProductExe"));
                    let (state, current, fine) = product_state(get("productState")).unwrap_or(("Não informado", "", true));
                    // O firewall não tem definições para estarem em dia.
                    let current = if class == "FirewallProduct" { "" } else { current };
                    // Com outro no comando, o do Windows fica desativado de propósito.
                    let alert = !fine && (products.len() == 1 || state == "Vencido");
                    out.push(line(format!("{kind}: {}", get("displayName")), state, joined([current.to_string(), path.clone()])).at(path).alert(alert));
                }
            }
            // Os servidores não têm Centro de Segurança.
            Err(error) => out.push(line(kind, "Não foi possível consultar", error)),
        }
    }
    for (kind, provider) in [("Controle de Conta de Usuário", 32), ("Opções da Internet", 16), ("Serviço do Centro de Segurança", 64)] {
        if let Some((value, alert)) = verdict(provider) {
            out.push(line(kind, value, "o que o Windows acha desta proteção").alert(alert));
        }
    }
    under(CENTER, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estados_de_um_antivirus() {
        // 0x061100: ligado e em dia; 0x061110: ligado, mas velho.
        assert_eq!(product_state("397568"), Some(("Ativado", "atualizado", true)));
        assert_eq!(product_state("397584"), Some(("Ativado", "desatualizado", false)));
        assert_eq!(product_state(&0x06_0100u32.to_string()).map(|s| s.0), Some("Desativado"));
        assert_eq!(product_state(&0x06_2100u32.to_string()).map(|s| s.0), Some("Suspenso por um tempo"));
        assert_eq!(product_state(&0x06_3100u32.to_string()).map(|s| s.0), Some("Vencido"));
        assert_eq!((product_state(&0x06_7100u32.to_string()), product_state("")), (None, None));
    }
}
