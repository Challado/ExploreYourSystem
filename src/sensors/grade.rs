//! A nota de saúde de um disco, a vida que ainda lhe resta e quanto se grava por dia:
//! contas nossas, feitas com o que o próprio disco informou, e ditas como tais.

use super::*;

/// O que a conta usa e nem sempre aparece como número: as horas ligado e os bytes gravados
/// (só de quem os informa numa unidade certa).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Record {
    pub hours: Option<u64>,
    pub written: Option<f64>,
}

/// Um motivo que segura a nota: o valor do sensor a partir do qual vale, a nota máxima e o que dizer.
type Cap = (&'static str, f32, f32, &'static str);

const CAPS: [Cap; 8] = [
    ("Setores realocados", 100.0, 30.0, "muitos setores já foram trocados por outros da reserva"),
    ("Setores realocados", 10.0, 50.0, "vários setores já foram trocados por outros da reserva"),
    ("Setores ilegíveis", 0.0, 50.0, "há setores que o disco não consegue ler"),
    ("Setores à espera de realocação", 0.0, 50.0, "há setores suspeitos à espera de serem trocados"),
    ("Erros não corrigíveis", 0.0, 60.0, "houve erros que o disco não conseguiu corrigir"),
    ("Erros de dados", 0.0, 60.0, "houve erros que o disco não conseguiu corrigir"),
    ("Setores realocados", 0.0, 70.0, "há setores trocados por outros da reserva"),
    ("Vida útil usada", 99.99, 10.0, "o desgaste chegou ao que o fabricante previu"),
];

/// Põe a nota logo depois do estado, e no fim a estimativa de vida e o ritmo de gravação.
pub(super) fn judge(health: &mut Vec<Reading>, record: Record) {
    let value = |name: &str| {
        health.iter().find(|known| known.name == name && matches!(known.kind, Kind::Life | Kind::Count)).map(|known| match known.value {
            Value::Number(value) => value,
            // Grande demais para caber num número destes.
            Value::Text(_) => f32::MAX,
        })
    };
    let state = health.first().filter(|known| known.name == "Estado").and_then(|known| if let Value::Text(text) = &known.value { Some(text.as_str()) } else { None }).unwrap_or("");
    let left = value("Vida restante").or_else(|| value("Vida útil usada").map(|used| (100.0 - used).max(0.0)));
    let failing = state == FAILING;
    // Sem um número sequer do disco não há o que julgar.
    if !failing && left.is_none() && !CAPS.iter().any(|(name, ..)| value(name).is_some()) {
        return;
    }
    let mut worst = match left {
        Some(left) if left < 100.0 => (left, format!("o desgaste: resta {left:.0} % da vida que o fabricante previu")),
        _ => (100.0, "nada a descontar".to_string()),
    };
    let mut hold = |cap: f32, why: String| {
        if cap < worst.0 {
            worst = (cap, why);
        }
    };
    if failing {
        hold(10.0, "o próprio disco prevê que vai falhar".to_string());
    } else if state == WARNING {
        hold(30.0, "o próprio disco está em alerta".to_string());
    }
    for (name, above, cap, why) in CAPS {
        if value(name).is_some_and(|value| value > above) {
            hold(cap, why.to_string());
        }
    }
    if let Some(spare) = value("Reserva de blocos").filter(|spare| *spare <= 100.0) {
        hold(spare, format!("a reserva de blocos está em {spare:.0} %"));
    }
    let used = value("Vida útil usada").or_else(|| value("Vida restante").map(|left| 100.0 - left));
    health.insert(1.min(health.len()), number("Nota de saúde", Kind::Life, worst.0.round(), format!("uma conta deste programa: {}", worst.1)));
    if let (Some(hours_on), Some(used)) = (record.hours.filter(|hours| *hours >= 24), used.filter(|used| (1.0..100.0).contains(used))) {
        let left = (hours_on as f64 / used as f64 * (100.0 - used as f64)) as u64;
        health.push(words("Vida estimada", Kind::Health, hours(left), format!("estimativa em tempo ligado, no ritmo de até hoje: {used:.0} % gastos em {}", hours(hours_on))));
    }
    if let (Some(hours_on), Some(written)) = (record.hours.filter(|hours| *hours >= 24), record.written.filter(|bytes| *bytes > 0.0)) {
        health.push(words("Gravado por dia", Kind::Health, amount(written / hours_on as f64 * 24.0), "em média desde novo, por 24 horas de disco ligado"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(text: &str) -> Reading {
        words("Estado", Kind::Health, text, "")
    }

    fn grade(mut list: Vec<Reading>, record: Record) -> (Option<f32>, Vec<Reading>) {
        judge(&mut list, record);
        let note = list.iter().find(|known| known.name == "Nota de saúde").and_then(|known| if let Value::Number(value) = known.value { Some(value) } else { None });
        (note, list)
    }

    #[test]
    fn a_nota_nunca_passa_do_que_o_disco_diz() {
        let note = |list: Vec<Reading>| grade(list, Record::default()).0;
        let life = |used: f32| number("Vida útil usada", Kind::Life, used, "");
        assert_eq!(note(vec![state("Sem alertas"), life(6.0)]), Some(94.0));
        assert_eq!(note(vec![state(FAILING), life(6.0)]), Some(10.0));
        assert_eq!(note(vec![state(WARNING), life(80.0)]), Some(20.0));
        assert_eq!(note(vec![state("Sem alertas"), life(130.0)]), Some(0.0));
        // Só o veredito, sem número nenhum: não há o que julgar, a não ser que ele preveja falha.
        assert_eq!((note(vec![state("Sem alertas")]), note(vec![state(FAILING)])), (None, Some(10.0)));
        let moved = |count: u64| note(vec![state("Atenção"), counted("Setores realocados", count, "")]);
        assert_eq!([moved(0), moved(3), moved(11), moved(101), moved(1 << 30)], [100.0, 70.0, 50.0, 30.0, 30.0].map(Some));
        assert_eq!(note(vec![state("Sem alertas"), life(0.0), number("Reserva de blocos", Kind::Life, 40.0, "")]), Some(40.0));
        assert_eq!(note(vec![]), None);
    }

    #[test]
    fn a_vida_e_o_ritmo() {
        let list = vec![state("Sem alertas"), number("Vida restante", Kind::Life, 90.0, "")];
        let (_, out) = grade(list.clone(), Record { hours: Some(1000), written: Some(1e12) });
        let text = |name: &str| out.iter().find(|known| known.name == name).map(|known| known.value.clone());
        assert_eq!(text("Vida estimada"), Some(Value::Text("9.000 h (375 dias)".into())));
        assert_eq!(text("Gravado por dia"), Some(Value::Text("24,0 GB".into())));
        // Um disco de poucas horas ou sem desgaste ainda não diz nada.
        let (_, out) = grade(list, Record { hours: Some(5), written: Some(1e12) });
        assert_eq!(out.len(), 3);
        assert_eq!(out[1].name, "Nota de saúde");
    }
}
