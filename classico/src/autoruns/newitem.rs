//! A caixa "Novo item na inicialização", e o liga e desliga dos itens que já existem. Esperar um
//! tempo depois do logon não dá: o agendador destes Windows não sabe.

use super::*;
use crate::aw;
use crate::cell::Global;
use crate::outsidebox::{EDIT, Maker, text_of};
use crate::ui::*;

pub const CLASS: &str = "ExploreYourSystemClassicoInicio";
/// O nome no menu da página e no de um processo.
pub const LABEL: &str = "Novo item na inicialização…";
pub const PROCESS_LABEL: &str = "Abrir junto com o Windows…";

const OK: usize = 1;
const CANCEL: usize = 2;
const PROGRAM: usize = 10;
const ARGUMENTS: usize = 11;
const NAME: usize = 12;
const WHO: usize = 13;
const HOW: usize = 14;
const FILE: usize = 15;

struct State {
    program: H,
    arguments: H,
    name: H,
    who: H,
    how: H,
}

static STATE: Global<Option<State>> = Global::new(None);

fn stem(path: &str) -> String {
    let name = name_of(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_string()
}

/// Os modos de abrir: o último, antes do logon, só existe no 95, 98 e Me.
fn ways() -> Vec<String> {
    let mut out = vec![tr("Registro (chave Run)"), tr("Atalho na pasta Inicializar")];
    if !windows().nt {
        out.push(tr("Registro, antes do logon (chave RunServices)"));
    }
    out
}

pub fn open(owner: H, program: &str) {
    if STATE.with(|s| s.is_some()) {
        return;
    }
    let Some(m) = Maker::new(CLASS, LABEL, 460, 216, owner) else { return };
    set_text(m.window, tr(LABEL).trim_end_matches('…'));
    const FIELD: i32 = 122;
    const WIDE: i32 = 460 - 8 - FIELD;
    m.name("Programa", 8, 14, FIELD - 12);
    let file = m.add("EDIT", program, EDIT, PROGRAM, FIELD, 11, WIDE - 86, 21);
    m.buttons([(FILE, "Arquivo…")], FIELD + WIDE - 80, 10, 80);
    m.name("Argumentos", 8, 41, FIELD - 12);
    let arguments = m.add("EDIT", "", EDIT, ARGUMENTS, FIELD, 38, WIDE, 21);
    m.name("Nome", 8, 68, FIELD - 12);
    let name = m.add("EDIT", &stem(program), EDIT, NAME, FIELD, 65, WIDE, 21);
    m.name("Para quem", 8, 95, FIELD - 12);
    let who = m.combo(WHO, &[tr("este usuário"), tr("todos os usuários")], 0, FIELD, 92, WIDE);
    m.name("Por onde", 8, 122, FIELD - 12);
    let how = m.combo(HOW, &ways(), 0, FIELD, 119, WIDE);
    m.label("O Agendador de Tarefas deste Windows não sabe esperar depois do logon: o programa abre junto com os outros.", 8, 148, 444, 32);
    m.buttons([(OK, "OK"), (CANCEL, "Cancelar")], 460 - 8 - 190, 186, 190);
    STATE.set(Some(State { program: file, arguments, name, who, how }));
    begin_dialog(m.window, owner, file);
}

fn accept(window: H) {
    let Some(fields) = STATE.with(|s| s.as_ref().map(|s| [s.program, s.arguments, s.name].map(text_of))) else { return };
    let [who, how] = STATE.with(|s| s.as_ref().map(|s| [s.who, s.how])).unwrap_or_default().map(|combo| send(combo, 0x147, 0, 0).max(0));
    let [program, arguments, name] = fields;
    match add(program.trim().trim_matches('"'), arguments.trim(), name.trim(), who == 1, how as usize) {
        Ok(()) => {
            close(window);
            crate::window::refresh(true);
        }
        Err(text) => tell(window, &text),
    }
}

fn add(program: &str, arguments: &str, name: &str, everyone: bool, how: usize) -> Result<(), String> {
    let file = expand(program);
    if program.is_empty() || program.contains('"') {
        return Err(tr("Escolha o programa."));
    }
    if !missing(&file).is_empty() {
        return Err(fill("O arquivo não existe: {0}", &[&file]));
    }
    // O nome vira um arquivo ou um valor do registro.
    if name.is_empty() || name.len() > 200 || name.ends_with('.') || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(tr("Escreva um nome sem \\ / : * ? \" < > |"));
    }
    let (root, taken, refused) = (if everyone { HKLM } else { HKCU }, || tr("Já existe um item com este nome."), || tr("O Windows recusou. Para todos os usuários, é preciso ser administrador."));
    if how == 1 {
        let folder = text(root, &format!("{CURRENT}\\Explorer\\Shell Folders"), if everyone { "Common Startup" } else { "Startup" });
        if folder.is_empty() {
            return Err(tr("A pasta Inicializar não foi encontrada."));
        }
        let path = format!("{}\\{name}.lnk", folder.trim_end_matches('\\'));
        if sys::stamp_of(&path).is_some() {
            return Err(taken());
        }
        let from = file.rsplit_once('\\').map_or("", |(folder, _)| folder);
        let library = com::Library::open();
        return if library.is_some_and(|library| com::make_shortcut(&library, &path, &file, arguments, from)) { Ok(()) } else { Err(refused()) };
    }
    let path = format!("{CURRENT}\\{}", if how == 2 { "RunServices" } else { "Run" });
    if Key::open(root, &path).is_some_and(|key| key.has(name)) {
        return Err(taken());
    }
    let command = format!("\"{program}\" {arguments}").trim().to_string();
    let kind = if command.contains('%') { 2 } else { 1 };
    let value = z(&command);
    // SAFETY: `value` guarda `bytes()` bytes, com o zero do fim, e vive até o fim da chamada.
    let data = unsafe { core::slice::from_raw_parts(value.ptr() as *const u8, value.bytes() as usize) };
    if Key::create(root, &path).is_some_and(|key| key.set(name, kind, data)) { Ok(()) } else { Err(refused()) }
}

// --- Ligar e desligar ---------------------------------------------------------------------------

/// A pasta irmã da "Inicializar" em que o msconfig guarda os atalhos desligados.
const ASIDE: &str = "Disabled Startup Items";

/// O outro lado de um item: `Some((ligado agora, o lugar para onde vai))`. O que roda uma vez só
/// e o que a diretiva manda não têm como ser desligados.
fn other_side(target: &Target) -> Option<(bool, String)> {
    match target {
        Target::Value(_, path, _) => {
            let last = path.rsplit('\\').next()?;
            match last.strip_suffix('-') {
                Some(on) => ["Run", "RunServices"].contains(&on).then(|| (false, path[..path.len() - 1].to_string())),
                None => (["Run", "RunServices"].contains(&last) && !path.contains("\\Policies\\")).then(|| (true, format!("{path}-"))),
            }
        }
        Target::File(path) => {
            let (folder, name) = path.rsplit_once('\\')?;
            let (above, last) = folder.rsplit_once('\\')?;
            if last == ASIDE {
                // A pasta de volta é a da mesma conta: a que divide a de cima com esta.
                let back = startup_folders().into_iter().map(|(_, folder)| folder).find(|folder| folder.rsplit_once('\\').is_some_and(|(up, _)| up.eq_ignore_ascii_case(above)))?;
                return Some((false, format!("{back}\\{name}")));
            }
            Some((true, format!("{above}\\{ASIDE}\\{name}")))
        }
        _ => None,
    }
}

/// Ligado, desligado, ou `None` onde não há essa escolha.
pub fn state(target: &Target) -> Option<bool> {
    other_side(target).map(|(on, _)| on)
}

/// Passa o item para o outro lado, sem perder nada dele.
pub fn switch(target: &Target) -> bool {
    match (other_side(target), target) {
        (Some((_, to)), Target::Value(root, path, name)) => {
            let Some((kind, data)) = Key::open(*root, path).and_then(|key| key.bytes(name)) else { return false };
            // Um de mesmo nome já desligado não se apaga.
            let Some(there) = Key::create(*root, &to).filter(|key| !key.has(name)) else { return false };
            there.set(name, kind, &data) && Key::edit(*root, path).is_some_and(|key| key.delete(name))
        }
        (Some((_, to)), Target::File(path)) => {
            let (from, new) = (z(path), z(&to));
            let folder = z(to.rsplit_once('\\').map_or("", |(folder, _)| folder));
            aw!(CreateDirectoryA / CreateDirectoryW(folder.ptr(), 0));
            aw!(MoveFileA / MoveFileW(from.ptr(), new.ptr())) != 0
        }
        _ => false,
    }
}

/// Os atalhos que estão de lado.
pub(super) fn set_aside(list: &mut List, com: Option<&com::Library>) {
    for (_, folder) in startup_folders() {
        if let Some((above, _)) = folder.rsplit_once('\\') {
            in_folder(list, com, &format!("{above}\\{ASIDE}"), true);
        }
    }
}

fn close(window: H) {
    STATE.set(None);
    end_dialog(window);
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    match message {
        0x111 if w >> 16 == 0 => match w & 0xFFFF {
            OK => accept(window),
            CANCEL => close(window),
            FILE => {
                if let Some(path) = choose_file(window)
                    && let Some((program, name)) = STATE.with(|s| s.as_ref().map(|s| (s.program, s.name)))
                {
                    // O nome só muda se ainda era o do programa anterior.
                    let (before, typed) = (stem(&text_of(program)), text_of(name));
                    set_text(program, &path);
                    if typed.is_empty() || typed == before {
                        set_text(name, &stem(&path));
                    }
                }
            }
            _ => {}
        },
        0x10 => close(window),
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_outro_lado() {
        let value = |path: &str| other_side(&Target::Value(HKCU, path.to_string(), "x".to_string()));
        assert_eq!(value("Software\\Run"), Some((true, "Software\\Run-".to_string())));
        assert_eq!(value("Software\\RunServices-"), Some((false, "Software\\RunServices".to_string())));
        assert_eq!([value("Software\\RunOnce"), value("A\\Policies\\Explorer\\Run"), value("RunOnce-")], [None, None, None]);
        assert_eq!(other_side(&Target::File("C:\\M\\Inicializar\\x.lnk".to_string())), Some((true, "C:\\M\\Disabled Startup Items\\x.lnk".to_string())));
        assert_eq!(state(&Target::Nothing), None);
    }

    /// Acrescenta, desliga, liga e tira: só o que o próprio teste criou.
    #[test]
    fn um_item_do_comeco_ao_fim() {
        let program = crate::config::program();
        assert!(add("C:\\nada\\nada.exe", "", "x", false, 0).is_err() && add(&program, "", "a|b", false, 0).is_err());
        let path = format!("{CURRENT}\\Run");
        add(&program, "/x y", "ExploreTesteNovo", false, 0).unwrap();
        assert!(add(&program, "", "ExploreTesteNovo", false, 0).is_err(), "o nome já existe");
        let on = Target::Value(HKCU, path.clone(), "ExploreTesteNovo".to_string());
        assert!(switch(&on) && !Key::open(HKCU, &path).unwrap().has("ExploreTesteNovo"));
        let off = Target::Value(HKCU, format!("{path}-"), "ExploreTesteNovo".to_string());
        assert!(switch(&off) && !switch(&off));
        let key = Key::edit(HKCU, &path).unwrap();
        assert_eq!(key.text("ExploreTesteNovo"), Some(format!("\"{program}\" /x y")));
        assert!(key.delete("ExploreTesteNovo"));
    }
}
