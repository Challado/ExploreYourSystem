//! Prepara o ícone (em 16 cores, o que o Windows 95 entende) e os idiomas.
//!
//! Dos catálogos do programa principal só entram os textos que aparecem neste
//! código, mais os de `idiomas/`, que só existem aqui. Vão sem compressão: abrir
//! os do programa principal pede mais memória do que um 486 costuma ter.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// As 16 cores de sempre (azul, verde, vermelho).
const COLORS: [[u8; 3]; 16] = [
    [0, 0, 0], [0, 0, 128], [0, 128, 0], [0, 128, 128], [128, 0, 0], [128, 0, 128], [128, 128, 0], [192, 192, 192],
    [128, 128, 128], [0, 0, 255], [0, 255, 0], [0, 255, 255], [255, 0, 0], [255, 0, 255], [255, 255, 0], [255, 255, 255],
];
/// O perfil do gráfico do ícone, em frações do bloco (o mesmo do principal).
const PROFILE: [(f32, f32); 7] = [(0.13, 0.64), (0.27, 0.50), (0.39, 0.58), (0.53, 0.31), (0.65, 0.46), (0.78, 0.22), (0.87, 0.33)];

/// Um bloco escuro com o gráfico de atividade: a cor de cada ponto, ou nenhuma.
fn icon_pixel(x: usize, y: usize, n: usize) -> Option<usize> {
    let corner = if n > 16 { 3 } else { 2 };
    let edge = |v: usize| v.min(n - 1 - v);
    if edge(x) + edge(y) < corner {
        return None;
    }
    let f = (x as f32 + 0.5) / n as f32;
    let curve = PROFILE.windows(2).find(|w| f >= w[0].0 && f <= w[1].0).map(|w| w[0].1 + (w[1].1 - w[0].1) * (f - w[0].0) / (w[1].0 - w[0].0));
    let line = curve.map(|c| (c * n as f32) as usize);
    Some(match line {
        Some(line) if y == line || y == line + 1 => 10,
        Some(line) if y > line && (y as f32) < 0.8 * n as f32 => 2,
        _ => if y < n / 3 { 4 } else { 0 },
    })
}

fn icon_image(n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for value in [40u32, n as u32, 2 * n as u32, 1 | 4 << 16, 0, 0, 0, 0, 0, 0] {
        out.extend(value.to_le_bytes());
    }
    for [b, g, r] in COLORS {
        out.extend([b, g, r, 0]);
    }
    for y in (0..n).rev() {
        out.extend((0..n).step_by(2).map(|x| (icon_pixel(x, y, n).unwrap_or(0) << 4 | icon_pixel(x + 1, y, n).unwrap_or(0)) as u8));
    }
    for y in (0..n).rev() {
        let row = (0..n).fold(0u64, |row, x| row << 1 | icon_pixel(x, y, n).is_none() as u64) << (64 - n);
        out.extend(&row.to_be_bytes()[..n.div_ceil(32) * 4]);
    }
    out
}

fn resource(out: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for id in [kind, name] {
        out.extend(0xFFFFu16.to_le_bytes());
        out.extend(id.to_le_bytes());
    }
    out.extend([0u8; 4]);
    out.extend(if kind == 0 { 0u16 } else { 0x1030 }.to_le_bytes());
    out.extend([0u8; 10]);
    out.extend(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// O desenho moderno dos controles, no Windows XP; os outros ignoram.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<assemblyIdentity type="win32" name="ExploreYourSystemClassico" version="0.1.0.0" processorArchitecture="x86"/>
<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="x86" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
</assembly>
"#;

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let (dir, out) = (Path::new(&dir), std::env::var("OUT_DIR").unwrap());
    let out = Path::new(&out);
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=idiomas");
    println!("cargo:rerun-if-changed=../idiomas");

    let mut resources = Vec::new();
    resource(&mut resources, 0, 0, &[]);
    let mut group = vec![0, 0, 1, 0, 2, 0];
    for (id, n) in [(1u16, 32usize), (2, 16)] {
        let image = icon_image(n);
        resource(&mut resources, 3, id, &image);
        group.extend([n as u8, n as u8, 16, 0, 1, 0, 4, 0]);
        group.extend((image.len() as u32).to_le_bytes());
        group.extend(id.to_le_bytes());
    }
    resource(&mut resources, 14, 1, &group);
    resource(&mut resources, 24, 1, MANIFEST.as_bytes());
    let res = out.join("classico.res");
    std::fs::write(&res, resources).unwrap();
    if std::env::var("TARGET").unwrap().contains("windows95") {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
    println!("cargo:rustc-env=CLASSICO_BUILD={}", identity(dir));
    languages(dir, out);
}

fn identity(dir: &Path) -> String {
    let git = |args: &[&str]| {
        std::process::Command::new("git").args(args).current_dir(dir).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let head = dir.join("../.git/HEAD");
    if let Ok(text) = std::fs::read_to_string(&head) {
        println!("cargo:rerun-if-changed=../.git/HEAD");
        if let Some(reference) = text.strip_prefix("ref: ") {
            println!("cargo:rerun-if-changed=../.git/{}", reference.trim());
        }
    }
    match (git(&["rev-parse", "--short", "HEAD"]), git(&["log", "-1", "--format=%cd", "--date=format:%d/%m/%Y %H:%M"])) {
        (Some(commit), Some(date)) => format!("commit {commit} de {date}"),
        _ => String::new(),
    }
}

fn read_po(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut in_source = true;
    for line in text.lines().map(str::trim) {
        let quoted = if let Some(rest) = line.strip_prefix("msgid ") {
            entries.push(Default::default());
            in_source = true;
            rest
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            in_source = false;
            rest
        } else if line.starts_with('"') {
            line
        } else {
            continue;
        };
        let plain = unescape(&quoted[1..quoted.len() - 1]);
        if let Some(entry) = entries.last_mut() {
            if in_source { entry.0.push_str(&plain) } else { entry.1.push_str(&plain) }
        }
    }
    entries
}

fn unescape(text: &str) -> String {
    let (mut plain, mut chars) = (String::new(), text.chars());
    while let Some(c) = chars.next() {
        match (c, if c == '\\' { chars.next() } else { None }) {
            ('\\', Some('n')) => plain.push('\n'),
            ('\\', Some('t')) => plain.push('\t'),
            ('\\', Some(other)) => plain.push(other),
            _ => plain.push(c),
        }
    }
    plain
}

/// Todos os textos entre aspas do código, sem o `&` dos atalhos.
fn literals(dir: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    // Os módulos de dentro de outro ficam numa pasta com o nome dele.
    let mut files: Vec<_> = std::fs::read_dir(dir.join("src")).unwrap().map(|file| file.unwrap().path()).collect();
    while let Some(file) = files.pop() {
        if file.is_dir() {
            files.extend(std::fs::read_dir(&file).unwrap().map(|file| file.unwrap().path()));
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for line in source.lines().filter(|line| !line.trim_start().starts_with("//")) {
            let mut rest = line;
            while let Some(start) = rest.find('"') {
                let body = &rest[start + 1..];
                let mut end = 0;
                let bytes = body.as_bytes();
                while end < bytes.len() && bytes[end] != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                if end >= bytes.len() {
                    break;
                }
                found.insert(unescape(&body[..end]).replace('&', ""));
                rest = &body[end + 1..];
            }
        }
    }
    found
}

fn languages(dir: &Path, out: &Path) {
    let catalog = |code: &str| {
        let mut entries: HashMap<String, String> = read_po(&dir.join(format!("../idiomas/{code}.po"))).into_iter().collect();
        entries.extend(read_po(&dir.join(format!("idiomas/{code}.po"))).into_iter().filter(|(source, _)| !source.is_empty()));
        entries
    };
    let english = catalog("en");
    let keys: Vec<String> = literals(dir).into_iter().filter(|text| !text.is_empty() && english.get(text).is_some_and(|t| !t.is_empty())).collect();
    let mut list: Vec<(String, String, String)> = std::fs::read_dir(dir.join("../idiomas"))
        .unwrap()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "po"))
        .map(|path| {
            let code = path.file_stem().unwrap().to_string_lossy().into_owned();
            let entries = catalog(&code);
            let name = entries[""].lines().find_map(|line| line.strip_prefix("X-Nome: ")).unwrap().to_string();
            let texts: Vec<&str> = keys.iter().map(|key| entries.get(key).filter(|t| !t.is_empty()).unwrap_or(&english[key]).as_str()).collect();
            (code, name, texts.join("\0"))
        })
        .collect();
    list.sort_by_key(|(_, name, _)| name.to_lowercase().replace('í', "i").replace('č', "c"));
    let mut code = format!("static KEYS: &[&str] = &{keys:?};\nstatic LANGUAGES: &[(&str, &str, &str)] = &[\n    (\"pt\", \"Português (Brasil)\", \"\"),\n");
    for (language, name, texts) in list {
        std::fs::write(out.join(format!("{language}.txt")), texts).unwrap();
        code += &format!("    ({language:?}, {name:?}, include_str!(concat!(env!(\"OUT_DIR\"), \"/{language}.txt\"))),\n");
    }
    code += "];\n";
    std::fs::write(out.join("idiomas.rs"), code).unwrap();
}
