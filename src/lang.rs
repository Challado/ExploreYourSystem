//! O idioma da interface.
//!
//! O programa inteiro é escrito em português, e é em português que ele guarda
//! e compara o que lê (chaves gravadas, filtros, árvore). A tradução acontece
//! no fim, na hora de mostrar: quem põe texto na tela passa por [`tr`] ou
//! [`localized`]. Trocar de idioma, assim, não muda nada do que está gravado.
//!
//! Cada idioma é um arquivo `idiomas/<código>.po` (formato gettext): o texto em
//! português e, embaixo, a tradução. O `build.rs` junta todos no executável,
//! comprimidos por `pack`; só o escolhido é aberto. O que faltar num idioma
//! aparece em inglês.
//!
//! Um texto montado ("Carregando: Drivers…") é reconhecido pelo modelo do
//! catálogo ("Carregando: {0}…"), e o que ocupa o lugar de {0} é traduzido à
//! parte. O que não é frase inteira (títulos juntados por " · ", ": ",
//! parênteses) é traduzido por pedaços. Nome de processo, caminho e o que mais
//! não estiver no catálogo passa como veio.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{GetDateFormatEx, GetLocaleInfoEx, GetUserPreferredUILanguages, LOCALE_SDECIMAL, LOCALE_STHOUSAND, MUI_LANGUAGE_NAME};
use windows::core::{PCWSTR, PWSTR};

// `KEYS` (os textos em português) e `LANGUAGES` (código, nome e traduções).
include!(concat!(env!("OUT_DIR"), "/idiomas.rs"));

/// Onde a escolha fica gravada; vazio = o idioma do Windows.
pub const KEY: &str = "ui.language";
/// O idioma em que o programa é escrito.
pub const NATIVE: &str = "pt";
pub const AUTOMATIC: &str = "Automático (idioma do Windows)";

static CATALOG: RwLock<Option<Arc<Catalog>>> = RwLock::new(None);

/// Um texto com lugares a preencher.
struct Template {
    /// O texto fixo antes, entre e depois dos lugares.
    pieces: Vec<String>,
    /// A tradução: texto fixo ou o número de um lugar.
    target: Vec<Part>,
    /// Quantas letras fixas: entre dois modelos que servem, vence o maior.
    letters: usize,
    /// Com pouco texto fixo, só vale se os lugares tiverem números.
    strict: bool,
}

enum Part {
    Text(String),
    Slot(usize),
}

struct Catalog {
    code: &'static str,
    exact: HashMap<String, String>,
    templates: Vec<Template>,
    /// Os modelos que começam por cada letra, e os que começam por um lugar.
    by_first: HashMap<char, Vec<usize>>,
    open: Vec<usize>,
    numbers: Numbers,
    /// O que já foi traduzido (`None` = fica como está).
    cache: Mutex<HashMap<String, Option<String>>>,
}

/// Como escrever números e datas: as escolhas da pessoa em Configurações ▸
/// Hora e idioma ▸ Região, que os outros programas também seguem.
struct Numbers {
    decimal: String,
    thousand: String,
    date: Box<dyn Fn(u16, u16, u16) -> Option<String> + Send + Sync>,
}

/// Quantos textos traduzidos guardar.
const CACHE: usize = 8_000;

/// Os idiomas que existem: código e nome, cada um na própria língua.
pub fn languages() -> impl Iterator<Item = (&'static str, &'static str)> {
    LANGUAGES.iter().map(|(code, name, _)| (*code, *name))
}

/// Passa a usar o idioma `choice` (vazio = o do Windows).
pub fn set(choice: &str) {
    let code = if LANGUAGES.iter().any(|(code, ..)| *code == choice) { choice.to_string() } else { from_windows() };
    let catalog = Catalog::load(&code, Numbers::of_windows()).map(Arc::new);
    if let Ok(mut current) = CATALOG.write() {
        *current = catalog;
    }
}

/// O código do idioma em uso.
pub fn current() -> &'static str {
    active().map_or(NATIVE, |catalog| catalog.code)
}

/// O nome da opção: em qualquer idioma dá para reconhecer do que se trata.
pub fn title() -> String {
    let name = tr("Idioma");
    if name == "Language" { name.into_owned() } else { format!("{name} (Language)") }
}

/// A posição da escolha gravada: 0 é o automático, e depois `languages`.
pub fn choice() -> usize {
    let saved = crate::with_app(|app| app.store.get(KEY).unwrap_or("").to_string()).unwrap_or_default();
    LANGUAGES.iter().position(|(code, ..)| *code == saved).map_or(0, |index| index + 1)
}

/// Grava a escolha (pela posição, como em `choice`) e troca o idioma na hora.
pub fn choose(position: usize) {
    if position == choice() {
        return;
    }
    let code = position.checked_sub(1).and_then(|index| LANGUAGES.get(index)).map_or("", |(code, ..)| *code);
    crate::with_app(|app| {
        app.store.set(KEY, code);
        app.store.save();
    });
    let before = current();
    set(code);
    if current() != before {
        crate::openfiles::shell::refresh();
        crate::window::reopen();
    }
}

fn active() -> Option<Arc<Catalog>> {
    CATALOG.read().ok()?.clone()
}

/// O texto no idioma escolhido.
pub fn tr(text: &str) -> Cow<'_, str> {
    match active() {
        Some(catalog) => catalog.translate(text).map_or(Cow::Borrowed(text), Cow::Owned),
        None => Cow::Borrowed(text),
    }
}

/// O texto no idioma escolhido, em UTF-16 e com o zero do fim.
pub fn localized(text: &str) -> Vec<u16> {
    tr(text).encode_utf16().chain(std::iter::once(0)).collect()
}

/// O primeiro idioma da lista do Windows que existe aqui; senão, inglês.
fn from_windows() -> String {
    let (mut count, mut length) = (0, 0);
    let mut buffer = Vec::new();
    unsafe {
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut length).is_ok() {
            buffer = vec![0u16; length as usize];
            let _ = GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(PWSTR(buffer.as_mut_ptr())), &mut length);
        }
    }
    let list = String::from_utf16_lossy(&buffer);
    list.split('\0').filter(|tag| !tag.is_empty()).find_map(matching).unwrap_or("en").to_string()
}

/// O idioma daqui que atende a uma etiqueta do Windows ("pt-BR", "zh-Hant-TW").
fn matching(tag: &str) -> Option<&'static str> {
    let tag = tag.to_ascii_lowercase();
    let mut parts = tag.split('-');
    let language = match parts.next()? {
        "zh" => {
            let traditional = parts.any(|part| matches!(part, "hant" | "tw" | "hk" | "mo"));
            if traditional { "zh-Hant" } else { "zh-Hans" }
        }
        // O norueguês do Windows vem como "nb", "nn" ou "no".
        "nn" | "no" => "nb",
        // O sérvio existe nas duas escritas; em Montenegro usa-se a latina.
        "sr" if tag.split('-').any(|part| matches!(part, "latn" | "me")) => "sr-Latn",
        "tl" => "fil",
        "prs" => "fa",
        other => other,
    };
    LANGUAGES.iter().map(|(code, ..)| *code).find(|code| *code == language)
}

impl Numbers {
    fn of_windows() -> Self {
        let read = |kind: u32| {
            let mut buffer = [0u16; 8];
            let length = unsafe { GetLocaleInfoEx(PCWSTR::null(), kind, Some(&mut buffer)) }.max(1) as usize - 1;
            String::from_utf16_lossy(&buffer[..length])
        };
        let decimal = Some(read(LOCALE_SDECIMAL)).filter(|text| !text.is_empty()).unwrap_or_else(|| ".".to_string());
        Self { decimal, thousand: read(LOCALE_STHOUSAND), date: Box::new(windows_date) }
    }

    /// Reescreve os números ("1.234,5") e as datas ("31/12/2026") de um texto.
    fn apply(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
            // Um número colado numa palavra ("x1.234") faz parte de um nome.
            let glued = rest[..at].chars().next_back().or(out.chars().next_back().filter(|_| at == 0)).is_some_and(|c| c.is_alphanumeric() || matches!(c, '.' | ',' | '/' | '\\' | '_'));
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            let end = rest.find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ',' | '/')).unwrap_or(rest.len());
            let run = rest[..end].trim_end_matches(['.', ',', '/']);
            match self.number(run).or_else(|| self.day(run)).filter(|_| !glued) {
                Some(text) => out.push_str(&text),
                None => out.push_str(run),
            }
            rest = &rest[run.len()..];
        }
        out.push_str(rest);
        out
    }

    fn number(&self, run: &str) -> Option<String> {
        let (whole, fraction) = run.split_once(',').map_or((run, None), |(whole, fraction)| (whole, Some(fraction)));
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        let mut groups = whole.split('.');
        let first = groups.next().filter(|group| digits(group))?;
        let groups: Vec<&str> = groups.collect();
        let grouped = groups.is_empty() || first.len() <= 3 && groups.iter().all(|group| group.len() == 3 && digits(group));
        // Três pontos ou mais são de endereço IP ou de versão, a não ser que sobre
        // número demais para isso.
        let address = groups.len() == 3 && std::iter::once(&first).chain(&groups).all(|group| group.parse::<u16>().is_ok_and(|n| n < 256));
        if !grouped || address || fraction.is_some_and(|fraction| !digits(fraction)) {
            return None;
        }
        let mut out = first.to_string();
        for group in groups {
            out.push_str(&self.thousand);
            out.push_str(group);
        }
        if let Some(fraction) = fraction {
            out.push_str(&self.decimal);
            out.push_str(fraction);
        }
        Some(out)
    }

    fn day(&self, run: &str) -> Option<String> {
        let mut parts = run.split('/');
        let (day, month, year) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || (day.len(), month.len(), year.len()) != (2, 2, 4) {
            return None;
        }
        (self.date)(day.parse().ok()?, month.parse().ok()?, year.parse().ok()?)
    }
}

/// Uma data no formato curto do Windows.
fn windows_date(day: u16, month: u16, year: u16) -> Option<String> {
    let time = SYSTEMTIME { wDay: day, wMonth: month, wYear: year, ..Default::default() };
    let mut buffer = [0u16; 80];
    let length = unsafe { GetDateFormatEx(PCWSTR::null(), Default::default(), Some(&time), PCWSTR::null(), Some(&mut buffer), PCWSTR::null()) };
    (length > 1).then(|| String::from_utf16_lossy(&buffer[..length as usize - 1]))
}

/// Separa um modelo no texto fixo e nos lugares ({0}, {1}…).
fn parts(text: &str) -> Vec<Part> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut fixed = String::new();
    while let Some(at) = rest.find('{') {
        fixed.push_str(&rest[..at]);
        rest = &rest[at..];
        match rest.find('}').and_then(|end| Some((end, rest[1..end].parse::<usize>().ok()?))) {
            Some((end, slot)) => {
                if !fixed.is_empty() {
                    out.push(Part::Text(std::mem::take(&mut fixed)));
                }
                out.push(Part::Slot(slot));
                rest = &rest[end + 1..];
            }
            None => {
                fixed.push('{');
                rest = &rest[1..];
            }
        }
    }
    fixed.push_str(rest);
    if !fixed.is_empty() {
        out.push(Part::Text(fixed));
    }
    out
}

impl Template {
    fn new(source: &str, target: &str) -> Option<Self> {
        let mut pieces = vec![String::new()];
        for part in parts(source) {
            match part {
                Part::Text(text) => pieces.last_mut()?.push_str(&text),
                Part::Slot(_) => pieces.push(String::new()),
            }
        }
        if pieces.len() < 2 {
            return None;
        }
        let letters = |text: &str| text.chars().filter(|c| c.is_alphabetic()).count();
        let total = pieces.iter().map(|piece| letters(piece)).sum();
        // "Disco {0}" diz do que fala; "{0} de {1}" serve para qualquer coisa.
        let strict = total < 8 && letters(&pieces[0]) < 4;
        Some(Self { pieces, target: parts(target), letters: total, strict })
    }

    /// O que ocupa cada lugar, se o texto é deste modelo.
    fn slots<'a>(&self, text: &'a str) -> Option<Vec<&'a str>> {
        let (first, last) = (self.pieces.first()?, self.pieces.last()?);
        let mut rest = text.strip_prefix(first.as_str())?.strip_suffix(last.as_str())?;
        let mut out = Vec::with_capacity(self.pieces.len() - 1);
        for piece in &self.pieces[1..self.pieces.len() - 1] {
            let at = rest.find(piece.as_str())?;
            out.push(&rest[..at]);
            rest = &rest[at + piece.len()..];
        }
        out.push(rest);
        let numeric = |slot: &&str| slot.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '~' | '—'));
        // Um modelo curto não engole o que são vários textos juntados.
        let single = |slot: &&str| self.letters >= 12 || !BLOCKS.iter().chain(&JOINS[..3]).any(|separator| slot.contains(separator));
        (!self.strict && out.iter().all(single) || self.strict && out.iter().all(numeric)).then_some(out)
    }
}

/// O que separa textos que são traduzidos um por um, dos blocos maiores para os menores.
const BLOCKS: [&str; 5] = ["\0", "\n\n", "\n", "\t", "    "];
const JOINS: [&str; 8] = [" · ", " — ", "; ", ": ", " (", ", ", " / ", "  "];

/// Os textos do programa, em português, em inglês (que vale para o que falta
/// nos outros idiomas) e os de `packed`; um em cada thread, que é o demorado
/// ao abrir o programa.
fn unpack(packed: &'static [u8]) -> (String, String, String) {
    let english = LANGUAGES.iter().find(|(code, ..)| *code == "en").map_or(packed, |(.., packed)| *packed);
    let open = |packed: &[u8]| String::from_utf8(crate::pack::unpack(packed)).unwrap_or_default();
    std::thread::scope(|scope| {
        let keys = scope.spawn(|| open(KEYS));
        let same = std::ptr::eq(english, packed);
        let english = scope.spawn(|| open(english));
        let texts = if same { None } else { Some(open(packed)) };
        let (keys, english) = (keys.join().unwrap_or_default(), english.join().unwrap_or_default());
        let texts = texts.unwrap_or_else(|| english.clone());
        (keys, english, texts)
    })
}

impl Catalog {
    /// `None` para o português: nada a traduzir.
    fn load(code: &str, numbers: Numbers) -> Option<Self> {
        let (code, _, packed) = LANGUAGES.iter().find(|(known, ..)| *known == code)?;
        if packed.is_empty() {
            return None;
        }
        let (keys, english, texts) = unpack(packed);
        let texts = texts.split('\0').zip(english.split('\0')).map(|(text, english)| if text.is_empty() { english } else { text });
        Some(Self::new(code, keys.split('\0').zip(texts), numbers))
    }

    fn new<'a>(code: &'static str, entries: impl Iterator<Item = (&'a str, &'a str)>, numbers: Numbers) -> Self {
        let mut catalog = Self {
            code,
            exact: HashMap::new(),
            templates: Vec::new(),
            by_first: HashMap::new(),
            open: Vec::new(),
            numbers,
            cache: Mutex::new(HashMap::new()),
        };
        for (source, target) in entries {
            match Template::new(source, target) {
                Some(template) => {
                    let list = match template.pieces[0].chars().next() {
                        Some(first) => catalog.by_first.entry(first).or_default(),
                        None => &mut catalog.open,
                    };
                    list.push(catalog.templates.len());
                    catalog.templates.push(template);
                }
                None => {
                    catalog.exact.insert(source.to_string(), target.to_string());
                }
            }
        }
        catalog
    }

    /// `None` se o texto fica como está.
    fn translate(&self, text: &str) -> Option<String> {
        // Sem letra nem número (traços, "…") não há o que fazer.
        if !text.chars().any(char::is_alphanumeric) {
            return None;
        }
        if let Some(known) = self.cache.lock().ok()?.get(text) {
            return known.clone();
        }
        let done = Some(self.render(text, 0)).filter(|done| done != text);
        let mut cache = self.cache.lock().ok()?;
        if cache.len() >= CACHE {
            cache.clear();
        }
        cache.insert(text.to_string(), done.clone());
        done
    }

    fn render(&self, text: &str, depth: usize) -> String {
        self.known(text, depth).unwrap_or_else(|| self.numbers.apply(text))
    }

    /// A tradução, se o texto ou algum pedaço dele está no catálogo.
    fn known(&self, text: &str, depth: usize) -> Option<String> {
        let core = text.trim_matches(' ');
        if depth > 6 || !core.chars().any(char::is_alphabetic) {
            return None;
        }
        if core.len() < text.len() {
            let start = text.len() - text.trim_start_matches(' ').len();
            return Some(format!("{}{}{}", &text[..start], self.known(core, depth)?, &text[start + core.len()..]));
        }
        if let Some(found) = self.exact.get(core) {
            return Some(found.clone());
        }
        // Os menus marcam a letra de atalho com "&"; traduzidos, ficam sem ela
        // (o Windows usa então a primeira letra).
        if core.contains('&')
            && let Some(found) = self.exact.get(&core.replace('&', ""))
        {
            return Some(found.clone());
        }
        // "Tipo:" e "(vazio)" são "Tipo" e "vazio" com a pontuação em volta.
        // Senão, a pontuação pode ser do próprio modelo ("… para {0}:").
        if let Some(name) = core.strip_suffix(':').filter(|name| !name.contains(':'))
            && let Some(found) = self.known(name, depth + 1)
        {
            return Some(format!("{found}:"));
        }
        if let Some(inside) = core.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')).filter(|inside| !inside.contains(['(', ')']))
            && let Some(found) = self.known(inside, depth + 1)
        {
            return Some(format!("({found})"));
        }
        if let Some(separator) = BLOCKS.into_iter().find(|separator| core.contains(separator)) {
            return self.pieces(core, separator, depth);
        }
        if let Some(found) = self.fill(core, depth) {
            return Some(found);
        }
        JOINS.into_iter().filter(|separator| core.contains(separator)).find_map(|separator| self.pieces(core, separator, depth))
    }

    /// Traduz cada pedaço; `None` se nenhum é conhecido.
    fn pieces(&self, text: &str, separator: &str, depth: usize) -> Option<String> {
        let mut any = false;
        let done: Vec<String> = text
            .split(separator)
            .map(|piece| {
                // O fecho do parêntese fica fora do que se procura.
                let (inside, close) = if separator == " (" { piece.split_once(')').unwrap_or((piece, "")) } else { (piece, "") };
                let done = self.known(inside, depth + 1);
                any |= done.is_some();
                let done = done.unwrap_or_else(|| self.numbers.apply(inside));
                if inside.len() == piece.len() { done } else { format!("{done}){}", self.render(close, depth + 1)) }
            })
            .collect();
        any.then(|| done.join(separator))
    }

    /// Procura o modelo de que o texto foi montado e o preenche na tradução.
    fn fill(&self, text: &str, depth: usize) -> Option<String> {
        let candidates = text.chars().next().and_then(|first| self.by_first.get(&first)).into_iter().flatten().chain(&self.open);
        let (template, slots) = candidates
            .map(|index| &self.templates[*index])
            .filter_map(|template| Some((template, template.slots(text)?)))
            .max_by_key(|(template, _)| template.letters)?;
        // "Núcleo mais quente (69 °C)" é um nome inteiro com a medida, não um "Núcleo {0}".
        if !template.pieces.iter().any(|piece| piece.contains('('))
            && text.ends_with(')')
            && text.split_once(" (").is_some_and(|(name, _)| self.exact.contains_key(name))
        {
            return self.pieces(text, " (", depth);
        }
        Some(
            template
                .target
                .iter()
                .map(|part| match part {
                    Part::Text(text) => text.clone(),
                    Part::Slot(slot) => slots.get(*slot).map_or(String::new(), |slot| self.render(slot, depth + 1)),
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers() -> Numbers {
        Numbers { decimal: ".".into(), thousand: ",".into(), date: Box::new(|day, month, year| Some(format!("{month}/{day}/{year}"))) }
    }

    fn catalog(code: &str) -> Catalog {
        Catalog::load(code, numbers()).expect(code)
    }

    #[test]
    fn numeros_e_datas_no_formato_da_pessoa() {
        let n = numbers();
        for (from, to) in [
            ("1.234,5 MB", "1,234.5 MB"),
            ("12,3 %", "12.3 %"),
            ("31/12/2026 10:20:30", "12/31/2026 10:20:30"),
            ("1.234.567", "1,234,567"),
            ("192.168.100.200", "192.168.100.200"),
            ("10.0.26100.1", "10.0.26100.1"),
            ("C:\\a\\1.234", "C:\\a\\1.234"),
            ("abc", "abc"),
        ] {
            assert_eq!(n.apply(from), to);
        }
    }

    #[test]
    fn frases_montadas_e_pedacos() {
        let en = catalog("en");
        let tr = |text: &str| en.translate(text).unwrap_or_else(|| text.to_string());
        for (from, to) in [
            ("Sim", "Yes"),
            ("Carregando: Drivers…", "Loading: Drivers…"),
            ("Carregando: Serviços… (12 s)", "Loading: Services… (12 s)"),
            ("Atualizar\tF5", "Refresh\tF5"),
            ("  Processos: 1.234    Threads: 5.678", "  Processes: 1,234    Threads: 5,678"),
            ("Tipo:", "Type:"),
            ("Processadores permitidos para jogo.exe:", "Processors allowed for jogo.exe:"),
            ("Processadores em que jogo.exe (PID 12) pode executar:", "Processors on which jogo.exe (PID 12) can run:"),
            ("(vazio)", "(empty)"),
            ("notepad.exe", "notepad.exe"),
            ("C:\\Rede\\Sim", "C:\\Rede\\Sim"),
            ("Núcleo 3", "Core 3"),
            ("Núcleo 3 (69 °C)", "Core 3 (69 °C)"),
            ("Núcleo mais quente (69 °C)", "Hottest core (69 °C)"),
            ("Disco sem nome — disco 0, C:", "Unnamed disk — disk 0, C:"),
        ] {
            assert_eq!(tr(from), to);
        }
        // Fica português só o que não é texto nosso.
        let question = tr("Fazer logoff de Maria?\n\nOs programas abertos nessa sessão serão fechados e o que não foi salvo se perde.");
        assert!(question.contains("Maria") && !question.contains("programas"), "{question}");
    }

    #[test]
    fn todos_os_catalogos_abrem_inteiros() {
        let open = |packed: &[u8]| String::from_utf8(crate::pack::unpack(packed)).unwrap();
        let keys = open(KEYS);
        let keys: Vec<&str> = keys.split('\0').collect();
        assert!(keys.len() > 1000);
        for (code, name, packed) in LANGUAGES.iter().filter(|(.., packed)| !packed.is_empty()) {
            assert!(!name.is_empty());
            let texts = open(packed);
            let texts: Vec<&str> = texts.split('\0').collect();
            assert_eq!(keys.len(), texts.len(), "{code}");
            // O inglês preenche o que falta nos outros: nele não falta nada.
            assert!(*code != "en" || texts.iter().all(|text| !text.is_empty()));
            for (key, text) in keys.iter().zip(texts).filter(|(_, text)| !text.is_empty()) {
                let slots = |text: &str| {
                    let mut list: Vec<usize> = parts(text).iter().filter_map(|part| if let Part::Slot(slot) = part { Some(*slot) } else { None }).collect();
                    list.sort();
                    list
                };
                assert!(slots(key) == slots(text), "{code}: {key:?} → {text:?}");
            }
        }
    }

    #[test]
    fn o_idioma_do_windows() {
        for (tag, code) in [("pt-BR", "pt"), ("en-US", "en"), ("zh-TW", "zh-Hant"), ("zh-CN", "zh-Hans"), ("zh-Hant-HK", "zh-Hant"), ("nn-NO", "nb"), ("de-AT", "de"), ("sr-Latn-RS", "sr-Latn"), ("sr-Cyrl-RS", "sr"), ("prs-AF", "fa"), ("fil-PH", "fil")] {
            if LANGUAGES.iter().any(|(known, ..)| *known == code) {
                assert_eq!(matching(tag), Some(code), "{tag}");
            }
        }
        assert_eq!(matching("tlh"), None);
    }
}
