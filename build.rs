//! Embute o manifesto e o ícone no executável (linker da MSVC, sem
//! dependências extras nem compilador de recursos).
//!
//! O manifesto ativa os controles comuns v6 (ListView com visual moderno) e
//! declara o programa como ciente de DPI por monitor. O ícone (`app.ico`,
//! gerado por `tools/make_icon.py`) vira um arquivo `.res` montado aqui mesmo.

use std::path::Path;

/// O grupo de ícones do programa; o Explorer mostra o de menor número.
const ICON_GROUP: u16 = 1;
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_MANIFEST: u16 = 24;

/// Acrescenta um recurso (tipo e nome numéricos) no formato dos arquivos `.res`.
fn resource(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // tamanho do cabeçalho
    for id in [kind, name] {
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&id.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // versão dos dados
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // idioma neutro
    out.extend_from_slice(&[0; 8]); // versão e características
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// Converte um `.ico` nos recursos RT_ICON (um por imagem) e RT_GROUP_ICON.
fn icon_resources(ico: &[u8]) -> Vec<u8> {
    let word = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let dword = |at: usize| u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]) as usize;
    assert!(word(0) == 0 && word(2) == 1, "app.ico não é um arquivo de ícone");
    let count = word(4) as usize;

    let mut out = Vec::new();
    resource(&mut out, 0, 0, 0, &[]); // todo `.res` começa com um recurso vazio
    let mut group = Vec::new();
    group.extend_from_slice(&[0, 0, 1, 0]);
    group.extend_from_slice(&(count as u16).to_le_bytes());
    for i in 0..count {
        let entry = 6 + 16 * i;
        let (size, offset) = (dword(entry + 8), dword(entry + 12));
        let id = i as u16 + 1;
        resource(&mut out, RT_ICON, id, 0x1010, &ico[offset..offset + size]);
        // A entrada do grupo é a do arquivo, com o número do recurso no lugar da posição.
        group.extend_from_slice(&ico[entry..entry + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    resource(&mut out, RT_GROUP_ICON, ICON_GROUP, 0x1030, &group);
    out
}

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let manifest = Path::new(&dir).join("app.manifest");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=app.ico");
    let ico = std::fs::read(Path::new(&dir).join("app.ico")).expect("app.ico (gere com tools/make_icon.py)");
    let out = std::env::var("OUT_DIR").unwrap();
    let res = Path::new(&out).join("exploreyoursystem.res");
    let mut resources = icon_resources(&ico);

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        // Só para o laboratório fora do Windows (MinGW + Wine): o manifesto
        // vai como recurso (RT_MANIFEST 1) e o `.res` vira objeto pelo windres.
        let text = std::fs::read(&manifest).unwrap();
        resource(&mut resources, RT_MANIFEST, 1, 0x1030, &text);
        std::fs::write(&res, resources).unwrap();
        let object = Path::new(&out).join("exploreyoursystem_res.o");
        let status = std::process::Command::new("x86_64-w64-mingw32-windres")
            .args(["-J", "res", "-O", "coff", "-i"])
            .arg(&res)
            .arg("-o")
            .arg(&object)
            .status()
            .expect("x86_64-w64-mingw32-windres");
        assert!(status.success(), "windres falhou");
        println!("cargo:rustc-link-arg-bins={}", object.display());
    } else {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
        std::fs::write(&res, resources).unwrap();
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }

    build_identity(&dir);
}

/// O commit de onde o executável saiu, para a caixa "Sobre" dizer qual versão
/// está rodando (a versão do Cargo.toml não muda a cada entrega). Sem Git,
/// fica em branco.
fn build_identity(dir: &str) {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_default()
    };
    let commit = git(&["rev-parse", "--short", "HEAD"]);
    let date = git(&["log", "-1", "--format=%cd", "--date=format:%d/%m/%Y %H:%M"]);
    let identity = if commit.is_empty() { String::new() } else { format!("commit {commit} de {date}") };
    println!("cargo:rustc-env=EXPLOREYOURSYSTEM_BUILD={identity}");
    // Recompila quando o commit muda (o ramo atual e as referências compactadas).
    let head = Path::new(dir).join(".git").join("HEAD");
    if head.exists() {
        println!("cargo:rerun-if-changed=.git/HEAD");
        if let Some(reference) = std::fs::read_to_string(&head).ok().and_then(|text| text.strip_prefix("ref: ").map(|r| r.trim().to_string())) {
            println!("cargo:rerun-if-changed=.git/{reference}");
        }
        println!("cargo:rerun-if-changed=.git/packed-refs");
    }
}
