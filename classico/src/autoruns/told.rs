//! O que se sabe de cada item além de onde ele mora: o processo que ele pôs para rodar, o arquivo
//! dele, quando apareceu na lista e o que nele chama a atenção.

use super::*;
use crate::image;

/// O que se pergunta uma vez só para completar todas as linhas.
#[derive(Default)]
pub(super) struct Around {
    /// A que horas cada sessão entrou, e quando o Windows ligou.
    logons: Vec<(u32, u64)>,
    boot: u64,
    pub(super) processes: Vec<sys::Process>,
    used: Vec<crate::used::Used>,
    /// Quando cada item apareceu, do que o aviso de novidade anota.
    seen: Vec<(String, u64)>,
}

impl Around {
    pub(super) fn read() -> Self {
        let nt = windows().nt;
        let logons = if nt { crate::users::logons().into_iter().map(|(session, _, at)| (session, at)).collect() } else { Vec::new() };
        let used = crate::used::opened().into_iter().chain(crate::used::prefetched()).collect();
        Self { logons, boot: present() - sys::uptime() * 10_000_000, processes: if nt { sys::nt_processes() } else { Vec::new() }, used, seen: crate::alerts::seen() }
    }

    /// As colunas depois de "Baixado da Internet".
    pub(super) fn cells(&self, entry: &Entry, key: &str, file: &sys::File, pid: u32, others: usize) -> Vec<Cell> {
        let there = file.modified.is_some();
        let live = self.processes.iter().find(|process| pid != 0 && process.pid == pid);
        let writers = if there && windows().nt { crate::services::writers(&entry.path) } else { String::new() };
        let program = entry.path.to_ascii_lowercase().ends_with(".exe");
        let last = if program { self.used.iter().filter(|used| same_program(&used.path, &entry.path)).map(|used| used.last).max() } else { None };
        vec![
            t(notes(entry, there, !writers.is_empty(), others)),
            when(live.map(|process| process.started)),
            live.map_or(t(""), |process| t(self.after(process.session, process.started))),
            live.map_or(t(""), |process| n(process.memory_k)),
            live.and_then(|process| process.time).map_or(t(""), |time| valued(duration(time / 10_000_000), time)),
            when(self.seen.iter().find(|(known, _)| known == key).map(|(_, at)| *at)),
            t(whereabouts(entry)),
            t(&writers),
            if there { n((file.size as u64).div_ceil(1024)) } else { t("") },
            when(if there { image::built(&entry.path) } else { None }),
            t(if there { image::oldest_text(image::about(&entry.path).1) } else { String::new() }),
            t(if program { image::compatibility(&entry.path) } else { String::new() }),
            when(last),
        ]
    }

    /// Quanto depois do logon (ou da partida, para quem não é de ninguém) o processo abriu. Quem
    /// abriu muito depois não foi pela inicialização: aí não se diz nada.
    fn after(&self, session: Option<u32>, started: u64) -> String {
        const LATE: u64 = 15 * 60;
        let logon = self.logons.iter().filter(|(of, at)| Some(*of) == session && *at <= started).map(|(_, at)| *at).max();
        // No XP o serviço e quem entrou primeiro dividem a sessão: antes do logon, foi a partida.
        let (from, text) = match logon {
            Some(at) => (at, "{0} depois do logon"),
            None => (self.boot, "{0} depois de ligar"),
        };
        let seconds = started.saturating_sub(from) / 10_000_000;
        if started == 0 || from == 0 || started < from || seconds > LATE { String::new() } else { fill(text, &[&duration(seconds)]) }
    }
}

/// A Prefetch escreve "\DEVICE\HARDDISKVOLUME1\…": da pasta em diante é igual.
fn same_program(used: &str, path: &str) -> bool {
    let upper = used.to_uppercase();
    match upper.strip_prefix("\\DEVICE\\").and_then(|rest| rest.split_once('\\')) {
        Some((_, rest)) => path.get(3..).is_some_and(|own| own.to_uppercase() == rest),
        None => upper == path.to_uppercase(),
    }
}

/// Onde o item está guardado: a chave do registro, a pasta ou o arquivo.
fn whereabouts(entry: &Entry) -> String {
    match &entry.target {
        Target::Value(root, path, _) => format!("{}\\{path}", if *root == HKLM { "HKLM" } else if *root == HKU { "HKU" } else { "HKCU" }),
        Target::File(path) => path.clone(),
        _ => entry.place.clone(),
    }
}

/// O que se observa numa linha: só o que é de estranhar ou atrapalha. `others` = em quantos outros
/// lugares o mesmo programa também é iniciado.
fn notes(entry: &Entry, there: bool, open_to_others: bool, others: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    let path = entry.path.to_lowercase();
    let command = matches!(entry.target, Target::Value(..)) || matches!(entry.target, Target::Service(_)) && path.ends_with(".exe");
    if there && command && crate::services::unquoted(&entry.command) {
        out.push(tr("caminho com espaços e sem aspas: um programa de nome parecido pode abrir no lugar dele"));
    }
    if there && ["\\temp\\", "\\tmp\\"].iter().any(|folder| path.contains(folder)) {
        out.push(tr("está numa pasta temporária"));
    }
    // O que é da própria pessoa ela pode mesmo trocar: importa o que roda para todos.
    if open_to_others && matches!(entry.target, Target::Value(HKLM, ..) | Target::Service(_)) {
        out.push(tr("outras contas podem trocar o arquivo"));
    }
    match others {
        0 => {}
        1 => out.push(tr("iniciado também por outro item")),
        count => out.push(fill("iniciado também por outros {0} itens", &[&count.to_string()])),
    }
    out.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quanto_depois_do_logon() {
        const SECOND: u64 = 10_000_000;
        let around = Around { logons: vec![(0, 1000 * SECOND)], boot: 500 * SECOND, ..Default::default() };
        assert_eq!(around.after(Some(0), 1004 * SECOND), fill("{0} depois do logon", &[&duration(4)]));
        assert_eq!(around.after(Some(0), 510 * SECOND), fill("{0} depois de ligar", &[&duration(10)]));
        assert_eq!([around.after(Some(0), 9000 * SECOND), around.after(None, 0)], ["", ""]);
    }

    #[test]
    fn o_que_se_observa() {
        let run = |root, command: &str, path: &str| Entry { command: command.to_string(), path: path.to_string(), target: Target::Value(root, "Run".to_string(), "x".to_string()), ..Default::default() };
        assert!(!notes(&run(HKCU, "C:\\A B\\x.exe /s", "C:\\A B\\x.exe"), true, false, 0).is_empty());
        assert_eq!(notes(&run(HKCU, "\"C:\\A B\\x.exe\" /s", "C:\\A B\\x.exe"), true, true, 0), "");
        assert_eq!(notes(&run(HKCU, "C:\\Temp\\x.exe", "C:\\Temp\\x.exe"), true, false, 1), [tr("está numa pasta temporária"), tr("iniciado também por outro item")].join(" · "));
        assert_eq!(notes(&run(HKLM, "C:\\x.exe", "C:\\x.exe"), true, true, 0), tr("outras contas podem trocar o arquivo"));
        assert!(same_program("\\DEVICE\\HARDDISKVOLUME1\\A\\X.EXE", "C:\\a\\x.exe") && same_program("c:\\x.exe", "C:\\X.exe") && !same_program("c:\\y.exe", "C:\\x.exe"));
    }
}
