//! A ordem das linhas quando se clica num título: uma regra só para todas as listas.
//!
//! O que se compara é o que a pessoa lê. Número vale pelo tamanho, com a unidade dele; data e
//! hora, pelo momento; endereço, pelo valor; e texto segue o alfabeto, sem separar maiúscula nem
//! acento e com os números de dentro contando como números ("Núcleo 2" antes de "Núcleo 10",
//! "10.0.9" antes de "10.0.22"). Quem não tem valor fica antes dos que têm.
//!
//! As células chegam como o programa as escreve, antes da tradução.

use std::cmp::Ordering;

use windows::Win32::System::SystemInformation::GetLocalTime;

/// O que uma célula vale na comparação.
#[derive(Clone, Debug, Default)]
pub struct Key {
    /// Sem valor, número ou texto, nesta ordem.
    kind: u8,
    value: f64,
    /// O texto já sem maiúsculas nem acentos.
    text: String,
}

impl Key {
    pub fn number(value: f64) -> Self {
        Self { kind: 1, value, text: String::new() }
    }

    pub fn text(shown: &str) -> Self {
        Self { kind: if shown.is_empty() { 0 } else { 2 }, value: 0.0, text: plain(shown) }
    }

    /// Uma célula sem valor numa coluna de números: antes de todos os que têm.
    pub fn missing(shown: &str) -> Self {
        Self { text: plain(shown), ..Self::default() }
    }

    /// `shown` é a célula como aparece na tela, já traduzida; `numeric`, se a coluna é de
    /// números; `today`, o dia das horas que vêm sem data (`today()`).
    pub fn of(cell: &str, shown: &str, numeric: bool, today: [u32; 3]) -> Self {
        if numeric {
            return measure(cell).or_else(|| hexadecimal(cell)).or_else(|| first_number(cell)).map_or_else(|| Self::missing(shown), Self::number);
        }
        match moment(cell, today).or_else(|| measure(cell)) {
            Some(value) => Self::number(value),
            // Dois endereços altos podem dar o mesmo número: o texto desempata.
            None => hexadecimal(cell).map_or_else(|| Self::text(shown), |value| Self { kind: 1, value, text: plain(cell) }),
        }
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        self.kind.cmp(&other.kind).then_with(|| self.value.total_cmp(&other.value)).then_with(|| natural(&self.text, &other.text))
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Key {}

/// O dia de hoje: ano, mês e dia.
pub fn today() -> [u32; 3] {
    let now = unsafe { GetLocalTime() };
    [now.wYear as u32, now.wMonth as u32, now.wDay as u32]
}

/// Dois textos em ordem alfabética, como em toda lista.
pub fn texts(a: &str, b: &str) -> Ordering {
    natural(&plain(a), &plain(b))
}

/// Sem maiúsculas e sem os acentos das letras latinas: "Área" fica entre "Antes" e "Baixo".
fn plain(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).map(|c| if c.is_ascii() { c } else { base(c) }).collect()
}

fn base(letter: char) -> char {
    match letter {
        'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => 'c',
        'ď' | 'đ' => 'd',
        'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ğ' | 'ĝ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ł' | 'ĺ' | 'ļ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ț' | 'ŧ' => 't',
        'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'ё' => 'е',
        'й' => 'и',
        _ => letter,
    }
}

/// Letra a letra, mas cada sequência de algarismos vale o número que ela escreve.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else { return a.len().cmp(&b.len()) };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let run = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
            let ((left, a_rest), (right, b_rest)) = (a.split_at(run(a)), b.split_at(run(b)));
            let (own, other) = (left.trim_start_matches('0'), right.trim_start_matches('0'));
            // Sem os zeros da frente, o mais comprido é o maior.
            let order = own.len().cmp(&other.len()).then_with(|| own.cmp(other)).then_with(|| left.len().cmp(&right.len()));
            if order.is_ne() {
                return order;
            }
            (a, b) = (a_rest, b_rest);
        } else if x != y {
            return x.cmp(&y);
        } else {
            (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
        }
    }
}

/// Quanto vale uma unidade entre as do mesmo tipo, e se é de tempo (em segundos).
fn unit(word: &str) -> Option<(f64, bool)> {
    let scale = |power: i32, base: f64| Some((base.powi(power), false));
    match word.trim_end_matches("/s") {
        "B" | "bytes" => scale(0, 1024.0),
        "KB" => scale(1, 1024.0),
        "MB" => scale(2, 1024.0),
        "GB" => scale(3, 1024.0),
        "TB" => scale(4, 1024.0),
        "bps" | "Hz" | "W" | "V" | "A" | "Wh" => scale(0, 1000.0),
        "kbps" | "Kbps" | "kHz" => scale(1, 1000.0),
        "Mbps" | "MHz" => scale(2, 1000.0),
        "Gbps" | "GHz" => scale(3, 1000.0),
        "mW" | "mV" | "mA" | "mWh" => scale(-1, 1000.0),
        "ns" => Some((1e-9, true)),
        "µs" => Some((1e-6, true)),
        "ms" => Some((0.001, true)),
        "s" => Some((1.0, true)),
        "min" => Some((60.0, true)),
        "h" => Some((3600.0, true)),
        "dia" | "dias" => Some((86400.0, true)),
        _ => None,
    }
}

/// "1.234,5", como o programa escreve os números.
fn decimal(word: &str) -> Option<f64> {
    word.replace('.', "").replace(',', ".").parse().ok()
}

/// "1,5 MB/s" → 1572864; "2 dias e 3 h" → a soma, em segundos; sem unidade conhecida, nada.
fn measure(cell: &str) -> Option<f64> {
    if !cell.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        return None;
    }
    let mut words = cell.split_whitespace();
    let mut sum = None;
    while let Some(word) = words.next() {
        if word == "e" && sum.is_some() {
            continue;
        }
        let (scale, time) = unit(words.next()?)?;
        sum = Some(sum.unwrap_or(0.0) + decimal(word)? * scale);
        if !time {
            break;
        }
    }
    sum
}

/// "0x1A4" → 420.
fn hexadecimal(cell: &str) -> Option<f64> {
    let digits = cell.strip_prefix("0x")?;
    u64::from_str_radix(digits, 16).ok().map(|value| value as f64)
}

/// O primeiro número da célula: "1.234 de 5.000" → 1234; "≥ 80 °C; ≤ 20 °C" → 80.
fn first_number(cell: &str) -> Option<f64> {
    let start = cell.find(|c: char| c.is_ascii_digit())?;
    let rest = &cell[start..];
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',').unwrap_or(rest.len());
    let value = decimal(rest[..end].trim_end_matches(['.', ',']))?;
    Some(if cell[..start].ends_with(['-', '−']) { -value } else { value })
}

/// Uma data ou uma hora como número que cresce com o tempo: "24/12/2026 10:20:30",
/// "≤ 24/12/2026", "24/12 10:20" (a última vez que esse dia passou) ou "10:20" (hoje).
fn moment(cell: &str, today: [u32; 3]) -> Option<f64> {
    let cell = cell.strip_prefix("≤ ").unwrap_or(cell);
    let field = |text: &str, digits: usize| (text.len() == digits && text.bytes().all(|byte| byte.is_ascii_digit())).then(|| text.parse::<u32>().ok())?;
    let clock = |text: &str| {
        let mut parts = text.splitn(3, ':');
        let (hour, minute) = (field(parts.next()?, 2)?, field(parts.next()?, 2)?);
        let second = parts.next().map_or(Some(0), |part| field(part.split([',', '.']).next().unwrap_or(""), 2))?;
        Some(((hour * 100 + minute) * 100 + second) as f64)
    };
    let (first, rest) = cell.split_once(' ').unwrap_or((cell, ""));
    let [year, month, day] = today;
    let at = |year: u32, month: u32, day: u32, clock: f64| ((year * 100 + month) as f64 * 100.0 + day as f64) * 1e6 + clock;
    if first.contains(':') {
        return clock(first).filter(|_| rest.is_empty()).map(|clock| at(year, month, day, clock));
    }
    let mut parts = first.split('/');
    let (own_day, own_month) = (field(parts.next()?, 2)?, field(parts.next()?, 2)?);
    let time = clock(rest.split(' ').next().unwrap_or(""));
    let own_year = match (parts.next(), parts.next()) {
        (Some(text), None) => field(text, 4)?,
        // Sem o ano e sem a hora, "03/04" pode ser outra coisa.
        (None, None) if time.is_some() => year - ((own_month, own_day) > (month, day)) as u32,
        _ => return None,
    };
    Some(at(own_year, own_month, own_day, time.unwrap_or(0.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: [u32; 3] = [2026, 12, 29];

    /// Confere que as células estão na ordem, e que nenhuma empata com a vizinha.
    fn rises(numeric: bool, cells: &[&str]) {
        for pair in cells.windows(2) {
            let [a, b] = [pair[0], pair[1]].map(|cell| Key::of(cell, cell, numeric, TODAY));
            assert_eq!((a.cmp(&b), b.cmp(&a)), (Ordering::Less, Ordering::Greater), "{pair:?} {a:?} {b:?}");
        }
    }

    #[test]
    fn datas_na_ordem_do_tempo() {
        rises(false, &["", "02/01/2025", "30/12 08:00", "≤ 31/12/2025", "31/12 07:00", "01/01/2026", "01/01/2026 09:05", "01/01/2026 09:05:01", "01/01/2026 10:00:00", "28/12 23:59", "00:10", "20:13", "20:13:07", "abc"]);
        for other in ["", "abc", "10.0.0.1", "1/2/2025", "02/01/25", "02/01/2025/1", "≤ 80 °C", "03/04", "10:20 de ontem", "12:3", "::1"] {
            assert_eq!(moment(other, TODAY), None, "{other}");
        }
    }

    #[test]
    fn numeros_pela_unidade() {
        rises(true, &["—", "-3", "0", "7", "1.234", "1.050.000", "2.030.118.744.086"]);
        rises(true, &["não informado", "0 B", "900 KB/s", "1,5 MB/s", "2,3 GB"]);
        rises(true, &["12,5 ms", "40 s", "3 h 35 min", "2 dias e 3 h"]);
        rises(true, &["999 Mbps", "1,2 Gbps"]);
        rises(true, &["800 MHz", "1,2 GHz"]);
        rises(true, &["≤ 20 °C", "≥ 80 °C; ≤ 20 °C", "100 °C"]);
        rises(true, &["9 de 5.000", "1.234 de 5.000"]);
        rises(true, &["", "0,1 ×", "8,0 ×", "19,2 ×"]);
        assert_eq!([measure("2 dias e 3 h"), measure("1,5 MB/s"), first_number("-3"), first_number("—")], [Some(183_600.0), Some(1_572_864.0), Some(-3.0), None]);
    }

    #[test]
    fn textos_como_se_leem() {
        rises(false, &["Antes", "área", "Baixo", "Núcleo 2", "núcleo 10", "Zebra"]);
        rises(false, &["9.0.1", "10.0.9", "10.0.22"]);
        rises(false, &["192.168.0.9", "192.168.0.10", "192.168.10.1"]);
        rises(false, &["0x4", "0xFE", "0x1A4"]);
        rises(false, &["", "Atraso", "atraso 1"]);
        assert_eq!((texts("ÁGUA", "agua"), texts("a07", "a7")), (Ordering::Equal, Ordering::Greater));
        // Atraso de cada item, numa coluna alinhada à esquerda.
        rises(false, &["", "900 ms", "3 s", "2 min 5 s"]);
    }

    /// A ordem é a mesma com qualquer par que se compare: sem isso, ordenar derrubaria o programa.
    #[test]
    fn sem_voltas() {
        let cells = ["", "—", "10", "9", "não informado", "0x1F", "20:13", "28/12 05:00", "1,5 MB", "Área", "area 2", "01/01/2026", "a1b", "a01b"];
        for numeric in [false, true] {
            let mut keys: Vec<Key> = cells.iter().map(|cell| Key::of(cell, cell, numeric, TODAY)).collect();
            keys.sort();
            for (i, a) in keys.iter().enumerate() {
                assert!(keys[i..].iter().all(|b| a.cmp(b).is_le() && b.cmp(a).is_ge()), "{a:?}");
            }
        }
    }
}
