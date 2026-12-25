//! Os chips de sensores da Fintek, comuns nas placas de marca (Acer, HP, MSI) e
//! nas industriais.

use super::{Measures, Ports, get, silent, temperature, voltage, word};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Model {
    /// As entradas de tensão ligadas, uma por bit.
    volts: u16,
    fans: u8,
    temperatures: u8,
    /// A primeira temperatura fica no segundo lugar da tabela?
    second: bool,
}

/// O modelo, pelo número que ele informa.
pub fn model(id: u16) -> Option<(&'static str, Model)> {
    let model = |name, volts, fans, temperatures, second| Some((name, Model { volts, fans, temperatures, second }));
    match id {
        0x0901 => model("Fintek F71808E", 0x1BF, 3, 2, true),
        0x1001 => model("Fintek F71808A", 0x18F, 3, 2, true),
        0x0507 => model("Fintek F71858FG", 0x007, 3, 3, false),
        0x0903 => model("Fintek F71858AD", 0x007, 3, 3, false),
        0x0601 => model("Fintek F71862FG", 0x1FF, 3, 3, true),
        0x1106 => model("Fintek F71868A", 0x3FF, 3, 3, true),
        0x0814 => model("Fintek F71869", 0x1FF, 3, 3, true),
        0x1007 => model("Fintek F71869A", 0x1FF, 3, 3, true),
        0x0541 => model("Fintek F71882FG", 0x1FF, 4, 3, true),
        0x0723 => model("Fintek F71889FG", 0x1FF, 3, 3, true),
        0x0909 => model("Fintek F71889ED", 0x1FF, 3, 3, true),
        0x1005 => model("Fintek F71889A", 0x1FF, 3, 3, true),
        0x0581 => model("Fintek F8000", 0x007, 4, 3, false),
        0x1210 => model("Fintek F81768D", 0x7FF, 3, 3, true),
        0x0704 => model("Fintek F81865F", 0x07F, 2, 2, true),
        0x1010 => model("Fintek F81866A", 0x0FF, 3, 3, false),
        0x1502 => model("Fintek F81966", 0x0FF, 3, 3, false),
        0x1806 => model("Fintek F81968", 0x0FF, 3, 3, false),
        _ => None,
    }
}

/// `None` = o chip parou de responder.
pub fn measure(ports: &mut impl Ports, index: u16, model: Model) -> Option<Measures> {
    let mut raw = Vec::new();
    for i in (0..16u8).filter(|i| model.volts >> i & 1 == 1) {
        raw.push((i, get(ports, index, 0x20 + i)?));
    }
    if silent(&raw.iter().map(|(_, value)| *value).collect::<Vec<_>>()) {
        return None;
    }
    let mut out = Measures::default();
    // Só nos de nove entradas o manual diz quais passam por um divisor de dentro.
    let usual = model.volts & 0x1FF == 0x1FF;
    for (i, value) in raw {
        let (line, step) = match i {
            0 if usual => ("3VCC", 16.0),
            1 if usual => ("Núcleo do processador (Vcore)", 8.0),
            7 if usual => ("3VSB", 16.0),
            8 if usual => ("Bateria da placa (VBAT)", 16.0),
            _ => ("", 8.0),
        };
        out.volts.push(voltage(i as usize, line, value as f32 * step / 1000.0));
    }
    for i in 0..model.fans {
        let count = word(ports, index, 0xA0 + 16 * i)?;
        // O contador parado fica no fim da escala.
        out.fans.push((i as usize + 1, if count == 0 || count >= 0x0FFF { 0.0 } else { (1_500_000 / count as u32) as f32 }));
        if i < 3 {
            out.duty.push((i as usize + 1, get(ports, index, 0xA3 + 16 * i)? as f32 / 2.55));
        }
    }
    for i in 0..model.temperatures {
        let raw = get(ports, index, 0x70 + 2 * (i + u8::from(model.second)))?;
        out.temperatures.extend(temperature(&format!("Entrada {}", i + 1), raw));
    }
    Some(out)
}
