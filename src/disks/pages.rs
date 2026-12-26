//! O que os discos respondem, em bytes, e o que isso quer dizer: a página de
//! identificação dos discos ATA e a dos NVMe, os registros de cada um e a tabela
//! de partições. Só interpreta: quem pergunta é `disks`.

use windows::core::GUID;

use super::{Line, line, yes_no};
use crate::perf::{bytes, thousands};
use crate::sensors::{amount, ascii_at, hours, minutes, smart_page_valid, u16_at, u32_at, u64_at, utf16};

/// Um tamanho pequeno, em bytes.
pub fn exact(size: u64) -> String {
    format!("{} bytes", thousands(size))
}

/// O disco é de setores 512 nativos, 4K que se passam por 512, ou 4K?
pub fn sector_format(logical: u64, physical: u64) -> &'static str {
    match (logical, physical) {
        (512, 512) => "512n",
        (512, 4096) => "512e",
        (4096, 4096) => "4Kn",
        _ => "",
    }
}

// --- Identificação dos discos ATA --------------------------------------------------------

/// MB por segundo de cada modo Ultra DMA.
const UDMA: [&str; 7] = ["16,7", "25", "33", "44", "66", "100", "133"];

/// A resposta ao comando IDENTIFY DEVICE: 256 palavras de 16 bits.
pub struct Ata(Vec<u8>);

impl Ata {
    /// `None` se não é a identificação de um disco ATA.
    pub fn new(page: Vec<u8>) -> Option<Self> {
        let seal = page.get(510) == Some(&0xA5);
        let sound = !seal || page.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) == 0;
        // O bit 15 da primeira palavra é dos que não são discos (CD, fita).
        let own = Self(page);
        (own.0.len() == 512 && sound && own.word(0) & 0x8000 == 0 && own.0.iter().any(|b| *b != 0) && own.word(0) != 0xFFFF).then_some(own)
    }

    fn word(&self, index: usize) -> u16 {
        u16_at(&self.0, index * 2)
    }

    fn bit(&self, index: usize, bit: u32) -> bool {
        self.valid(index) && self.word(index) & (1 << bit) != 0
    }

    /// 0 e FFFF são de quem não preencheu a palavra.
    fn valid(&self, index: usize) -> bool {
        !matches!(self.word(index), 0 | 0xFFFF)
    }

    /// Rotações por minuto; `None` se não informa ou não gira.
    pub fn rpm(&self) -> Option<u32> {
        Some(self.word(217) as u32).filter(|rpm| (0x0401..0xFFFF).contains(rpm))
    }

    pub fn solid(&self) -> bool {
        self.word(217) == 1
    }

    /// O identificador único que o fabricante grava (WWN).
    pub fn wwn(&self) -> Option<Line> {
        (self.bit(87, 8) && self.word(108) >> 12 == 5).then(|| line("Identificador único (WWN)", (108..112).map(|i| format!("{:04X}", self.word(i))).collect::<String>(), ""))
    }

    /// O setor que o disco usa nas contas dele, em bytes.
    pub fn sector(&self) -> u64 {
        let own = (self.word(117) as u64 | (self.word(118) as u64) << 16) * 2;
        if self.word(106) >> 14 == 1 && self.bit(106, 12) && own >= 512 { own } else { 512 }
    }

    /// Guarda os registros que se leem pelo comando novo?
    pub fn keeps_logs(&self) -> bool {
        self.word(84) >> 14 == 1 && self.bit(84, 5)
    }

    /// Como perguntar o último setor de verdade, com a área oculta e tudo. `None` se o disco
    /// não sabe esconder setores.
    pub fn asks_native(&self) -> Option<crate::sensors::Command> {
        let wide = self.bit(83, 10);
        match () {
            () if self.bit(119, 8) => Some([0, 0, 0, 0, 0, 0x40, 0x78]),
            () if !self.bit(82, 10) => None,
            () if wide => Some([0, 0, 0, 0, 0, 0x40, 0x27]),
            () => Some([0, 0, 0, 0, 0, 0x40, 0xF8]),
        }
    }

    /// Os setores que o disco mostra ao computador.
    fn shown(&self) -> u64 {
        let long = (0..4).fold(0, |sum, i| sum | (self.word(100 + i) as u64) << (16 * i));
        let short = self.word(60) as u64 | (self.word(61) as u64) << 16;
        if self.bit(83, 10) && long > 0 { long } else { short }
    }

    /// O que fica fora da vista do computador. `last`: o último setor de verdade.
    pub fn hidden(&self, last: u64) -> Option<Line> {
        let (all, shown) = (last.checked_add(1)?, self.shown());
        // Resposta que não combina com o tamanho do disco não vale.
        if shown == 0 || all < shown || all / 4 > shown {
            return None;
        }
        let size = (all - shown) * self.sector();
        Some(line("Setores escondidos (HPA)", if size == 0 { "nenhum".to_string() } else { amount(size as f64) }, if size == 0 { "" } else { "o disco mostra ao computador menos do que tem: recuperação do fabricante ou sobra de outra ferramenta" }))
    }

    /// Responde ao SCT, que guarda as temperaturas extremas?
    pub fn tracks_heat(&self) -> bool {
        self.bit(206, 0)
    }

    /// O tamanho físico: 3,5 polegadas, M.2…
    fn form(&self) -> &'static str {
        if self.valid(168) { form(self.word(168) as u8) } else { "" }
    }

    pub fn body(&self) -> Vec<Line> {
        let mut out = Vec::new();
        if let Some(rpm) = self.rpm() {
            out.push(line("Rotação", format!("{} rpm", thousands(rpm as u64)), ""));
        }
        if !self.form().is_empty() {
            out.push(line("Formato físico", self.form(), ""));
        }
        // Em setores de 512 bytes; a norma aposentou o campo, e os HDs ainda o usam.
        if self.valid(21) && self.word(21) >= 1024 {
            out.push(line("Memória cache", bytes(self.word(21) as f64 * 512.0), ""));
        }
        out
    }

    /// A velocidade do SATA de uma geração, em Gb/s.
    fn sata(generation: u16) -> &'static str {
        match generation {
            1 => "1,5 Gb/s",
            2 => "3 Gb/s",
            3 => "6 Gb/s",
            _ => "",
        }
    }

    pub fn connection(&self) -> Vec<Line> {
        let mut out = Vec::new();
        if self.valid(76) {
            let now = if self.valid(77) { Self::sata(self.word(77) >> 1 & 7) } else { "" };
            let best = (1..=3).rev().find(|g| self.word(76) & (1 << g) != 0).map_or("", Self::sata);
            if !now.is_empty() {
                let slow = !best.is_empty() && now != best;
                out.push(line("Velocidade negociada", now, if slow { "abaixo do que o disco alcança: veja a porta e o cabo" } else { "" }));
            }
            if !best.is_empty() {
                out.push(line("Velocidade máxima", best, ""));
            }
        } else if let Some(mode) = (0..7).rev().find(|mode| self.bit(88, mode + 8)) {
            // O escolhido, nos discos IDE paralelos; nos SATA ele não quer dizer nada.
            out.push(line("Modo de transferência", format!("UDMA {mode}"), format!("até {} MB/s", UDMA[mode as usize])));
        }
        let version = ["ATA/ATAPI-4", "ATA/ATAPI-5", "ATA/ATAPI-6", "ATA/ATAPI-7", "ATA8-ACS", "ACS-2", "ACS-3", "ACS-4", "ACS-5"];
        if let Some(latest) = (0..version.len()).rev().find(|i| self.bit(80, *i as u32 + 4)) {
            let sata = ["1.0", "1.0a", "II", "2.5", "2.6", "3.0", "3.1", "3.2", "3.3", "3.4", "3.5"];
            let transport = (self.valid(222) && self.word(222) >> 12 == 1).then(|| (1..sata.len()).rev().find(|i| self.word(222) & (1 << i) != 0)).flatten();
            out.push(line("Norma", version[latest], transport.map_or(String::new(), |i| format!("SATA {}", sata[i]))));
        }
        if self.bit(76, 8) {
            out.push(line("Fila de comandos (NCQ)", (self.word(75) & 31) as u64 + 1, "pedidos ao mesmo tempo"));
        }
        out
    }

    /// Suportado (palavra e bit) e, noutra palavra, ligado.
    fn switch(&self, name: &str, (word, bit): (usize, u32), on: usize, detail: impl Into<String>) -> Line {
        let value = match (self.bit(word, bit), self.word(on) & (1 << bit) != 0) {
            (false, _) => "Não",
            (true, true) => "Ligado",
            (true, false) => "Desligado",
        };
        line(name, value, detail)
    }

    pub fn features(&self) -> Vec<Line> {
        let mut out = Vec::new();
        if self.solid() || self.bit(169, 0) {
            let after = if self.bit(69, 5) { "o que foi apagado volta como zeros" } else if self.bit(69, 14) { "o que foi apagado volta sempre igual" } else { "" };
            out.push(line("TRIM no disco", yes_no(self.bit(169, 0)), after));
        }
        out.push(self.switch("Cache de gravação", (82, 5), 85, ""));
        out.push(self.switch("Leitura antecipada", (82, 6), 85, ""));
        out.push(self.switch("SMART", (82, 0), 85, ""));
        let level = if self.bit(83, 3) && self.word(86) & 8 != 0 { format!("nível {}", self.word(91) & 0xFF) } else { String::new() };
        out.push(self.switch("Economia de energia (APM)", (83, 3), 86, level));
        if self.bit(83, 9) {
            out.push(self.switch("Redução de ruído (AAM)", (83, 9), 86, ""));
        }
        if self.valid(78) {
            out.push(line("Suspensão profunda (DEVSLP)", yes_no(self.bit(78, 8)), ""));
        }
        if self.valid(128) || self.valid(82) {
            let mut detail = Vec::new();
            if self.bit(128, 3) {
                detail.push("congelada pelo BIOS até desligar");
            }
            if self.bit(128, 4) {
                detail.push("tentativas esgotadas");
            }
            let value = match () {
                () if !self.bit(128, 0) => "Não",
                () if self.bit(128, 2) => "Bloqueado",
                () if self.bit(128, 1) => "Com senha",
                () => "Sem senha",
            };
            out.push(line("Senha do disco", value, detail.join(" · ")));
            if self.bit(128, 0) {
                // O número da senha mestra, não a senha: FFFE é o que sai da fábrica.
                if self.valid(92) {
                    let level = if self.bit(128, 8) { "nível máximo: sem a senha, só apagando tudo" } else { "nível alto: a mestra também abre" };
                    out.push(line("Senha mestra", if self.word(92) == 0xFFFE { "A da fábrica" } else { "Trocada" }, level));
                }
                for (name, word) in [("Duração do apagamento seguro", 89), ("Duração do apagamento reforçado", 90)] {
                    // Em pares de minutos; o bit de cima diz qual dos dois formatos é.
                    let raw = self.word(word);
                    let pairs = if raw & 0x8000 != 0 { raw & 0x7FFF } else { raw & 0xFF };
                    if self.valid(word) && pairs > 0 && (word == 89 || self.bit(128, 5)) {
                        out.push(line(name, minutes(pairs as u64 * 2), "estimativa do próprio disco"));
                    }
                }
            }
        }
        if self.bit(119, 7) {
            out.push(line("Estados de energia (EPC)", if self.word(120) & 0x80 != 0 { "Ligado" } else { "Desligado" }, "o disco para por partes: cabeças, rotação, motor"));
        }
        if self.valid(76) {
            let sides: Vec<&str> = [(self.bit(76, 9), "pedida pelo computador"), (self.bit(78, 3), "pedida pelo disco")].into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect();
            out.push(line("Economia na conexão SATA", yes_no(!sides.is_empty()), sides.join(", ")));
        }
        if self.bit(119, 1) {
            out.push(self.switch("Conferência do que foi gravado", (119, 1), 120, "lê de volta cada gravação"));
        }
        if self.word(48) >> 14 == 1 {
            out.push(line("Criptografia própria (TCG)", yes_no(self.bit(48, 0)), ""));
        }
        if self.valid(59) {
            let ways: Vec<&str> = [(13, "troca da chave"), (15, "apagamento dos blocos"), (14, "regravação")].into_iter().filter(|(bit, _)| self.bit(59, *bit)).map(|(_, name)| name).collect();
            out.push(line("Limpeza total (sanitize)", yes_no(self.bit(59, 12)), ways.join(", ")));
        }
        out.push(line("Área oculta (HPA)", yes_no(self.bit(82, 10)), "se o disco aceita esconder setores do sistema"));
        if self.bit(119, 5) {
            out.push(self.switch("Proteção contra queda", (119, 5), 120, ""));
        }
        if self.valid(69) && self.word(69) & 3 != 0 {
            let who = if self.word(69) & 3 == 1 { "trilhas sobrepostas, em zonas que o sistema pode administrar" } else { "trilhas sobrepostas: gravar por cima do que já existe é mais lento" };
            out.push(line("Gravação em faixas (SMR)", "Sim", who));
        }
        out
    }
}

/// O tamanho físico, pelo número que as normas ATA e SCSI dão a cada um.
fn form(code: u8) -> &'static str {
    match code & 0xF {
        1 => "5,25 polegadas",
        2 => "3,5 polegadas",
        3 => "2,5 polegadas",
        4 => "1,8 polegada",
        5 => "menor que 1,8 polegada",
        6 => "mSATA",
        7 => "M.2",
        8 => "MicroSSD",
        9 => "CFast",
        _ => "",
    }
}

/// A rotação e o tamanho físico de um SAS (página B1), que já conferiu ser ela.
pub fn scsi_body(d: &[u8]) -> Vec<Line> {
    let rpm = d.get(4..6).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
    let mut out = Vec::new();
    if (0x0401..0xFFFF).contains(&rpm) {
        out.push(line("Rotação", format!("{} rpm", thousands(rpm as u64)), ""));
    }
    // Só os cinco primeiros são da norma SCSI.
    if let Some(code) = d.get(7).map(|b| b & 0xF).filter(|code| (1..=5).contains(code)) {
        out.push(line("Formato físico", form(code), ""));
    }
    out
}

/// Um número das estatísticas, se o disco diz que ele existe e vale.
fn statistic(log: &[u8], page: usize, at: usize, size: u32) -> Option<u64> {
    let page_at = page * 512;
    let known = log.get(page_at + 2) == Some(&(page as u8)) && u16_at(log, page_at) == 1;
    let raw = u64_at(log, page_at + at);
    // No byte de cima: existe (bit 7) e vale (bit 6).
    (known && raw >> 62 == 3).then_some(raw & (u64::MAX >> (64 - size)))
}

/// As estatísticas que a norma ATA padroniza (registro 4): oito páginas. `sector`: o
/// tamanho dos setores em que o disco conta.
pub fn ata_statistics(log: &[u8], sector: u64) -> Vec<Line> {
    let value = |page: usize, at: usize, size: u32| statistic(log, page, at, size);
    let mut out = Vec::new();
    let mut add = |name: &str, found: Option<String>, detail: &str| out.extend(found.map(|text| line(name, text, detail)));
    let count = |page, at, size| value(page, at, size).map(thousands);
    let heat = |at| value(5, at, 8).map(|raw| format!("{} °C", raw as u8 as i8));
    add("Vida útil usada", value(7, 8, 8).map(|used| format!("{used} %")), "estimativa do fabricante; pode passar de 100 %");
    add("Tempo ligado", value(1, 16, 32).map(hours), "");
    add("Vezes ligado", count(1, 8, 32), "");
    let total = |at| value(1, at, 48).map(|sectors| amount(sectors as f64 * sector as f64));
    add("Total gravado", total(24), "");
    add("Total lido", total(40), "");
    add("Comandos de gravação", count(1, 32, 48), "");
    add("Comandos de leitura", count(1, 48, 48), "");
    add("Setores com erro pendente", count(1, 64, 32), "o disco tenta de novo ou os troca na próxima gravação");
    add("Esforço comparado ao previsto", value(1, 72, 16).map(|used| format!("{used} %")), "100 % é o uso para o qual o fabricante o projetou");
    add("Quedas livres percebidas", count(2, 8, 32), "");
    add("Impactos acima do limite", count(2, 16, 32), "");
    add("Tempo girando", value(3, 8, 32).map(hours), "");
    add("Horas de cabeça em uso", value(3, 16, 32).map(hours), "");
    add("Recolhimentos da cabeça", count(3, 24, 32), "");
    add("Setores realocados", count(3, 32, 32), "");
    add("Novas tentativas de leitura", count(3, 40, 32), "");
    add("Falhas ao começar a girar", count(3, 48, 32), "");
    add("Setores candidatos a realocação", count(3, 56, 32), "");
    add("Recolhimentos de emergência", count(3, 64, 32), "a cabeça saiu às pressas: queda ou falta de energia");
    add("Erros não corrigíveis", count(4, 8, 32), "");
    add("Reinícios no meio de um comando", count(4, 16, 32), "");
    add("Temperatura média, curto prazo", heat(16), "");
    add("Temperatura média, longo prazo", heat(24), "");
    add("Temperatura mais alta", heat(32), "desde novo");
    add("Temperatura mais baixa", heat(40), "desde novo");
    add("Máxima de operação", heat(88), "o que o fabricante especifica");
    add("Mínima de operação", heat(104), "o que o fabricante especifica");
    add("Maior média de curto prazo", heat(48), "desde novo");
    add("Menor média de curto prazo", heat(56), "desde novo");
    add("Maior média de longo prazo", heat(64), "desde novo");
    add("Menor média de longo prazo", heat(72), "desde novo");
    add("Tempo acima do especificado", value(5, 80, 32).map(minutes), "");
    add("Tempo abaixo do especificado", value(5, 96, 32).map(minutes), "");
    add("Erros no cabo (CRC)", count(6, 24, 32), "");
    add("Reinícios da conexão", count(6, 8, 32), "");
    add("Quedas da conexão percebidas", count(6, 16, 32), "cabo solto, energia ou a economia da conexão");
    out
}

/// As temperaturas extremas que o disco guarda (registro E0, do SCT).
pub fn ata_heat(page: &[u8]) -> Vec<Line> {
    let heat = |at: usize| page.get(at).map(|b| *b as i8).filter(|celsius| (-40..=125).contains(celsius) && *celsius != 0).map(|celsius| format!("{celsius} °C"));
    // Sem a de agora a página não é o que diz ser.
    if page.len() != 512 || !matches!(u16_at(page, 0), 2 | 3) || heat(200).is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (name, at, since) in [("Máxima desta vez", 202, "desde que o disco foi ligado"), ("Mínima desta vez", 201, "desde que o disco foi ligado"), ("Temperatura mais alta", 204, "desde novo"), ("Temperatura mais baixa", 203, "desde novo")] {
        out.extend(heat(at).map(|text| line(name, text, since)));
    }
    out.push(line("Vezes acima do limite", thousands(u32_at(page, 206) as u64), "medições acima da temperatura que o fabricante recomenda"));
    out
}

/// Os últimos erros que um disco ATA anotou (registro 1), do mais novo ao mais antigo.
pub fn ata_errors(page: &[u8]) -> Vec<Line> {
    if !smart_page_valid(page) {
        return Vec::new();
    }
    let mut out = vec![line("Erros anotados", thousands(u16_at(page, 452) as u64), "desde novo; o disco guarda os cinco últimos")];
    let latest = page[1] as usize;
    if !(1..=5).contains(&latest) {
        return out;
    }
    let entries = (0..5).map(|back| (latest + 4 - back) % 5).map(|slot| &page[62 + slot * 90..92 + slot * 90]).take_while(|entry| entry.iter().any(|b| *b != 0));
    for (order, entry) in entries.enumerate() {
        let kind = match entry[1] {
            e if e & 0x40 != 0 => "Setor ilegível",
            e if e & 0x80 != 0 => "Erro no cabo (CRC)",
            e if e & 0x10 != 0 => "Endereço não encontrado",
            e if e & 0x04 != 0 => "Comando recusado",
            _ => "Outro erro",
        };
        let sector = entry[3] as u64 | (entry[4] as u64) << 8 | (entry[5] as u64) << 16 | ((entry[6] & 0xF) as u64) << 24;
        let mut detail = vec![format!("com {} h de uso", thousands(u16_at(entry, 28) as u64))];
        if entry[1] & 0x50 != 0 {
            detail.push(format!("setor {}", thousands(sector)));
        }
        out.push(line(format!("Erro {}", order + 1), kind, detail.join(" · ")));
    }
    out
}

/// Quanto dura cada autoteste, na página de valores do SMART.
pub fn ata_test_times(page: &[u8]) -> Vec<Line> {
    if !smart_page_valid(page) {
        return Vec::new();
    }
    // Um correndo agora: quanto falta, em dezenas por cento.
    let running = (page[363] >> 4 == 0xF).then(|| line("Autoteste", "Em andamento", format!("faltam {} %", (page[363] & 0xF) as u32 * 10)));
    if page[367] & 0x10 == 0 {
        return running.into_iter().collect();
    }
    let long = if page[373] == 0xFF { u16_at(page, 375) } else { page[373] as u16 };
    let list = [("Duração do autoteste curto", page[372] as u16), ("Duração do autoteste completo", long), ("Duração do autoteste de transporte", page[374] as u16)];
    running.into_iter().chain(list.into_iter().filter(|(_, m)| !matches!(m, 0 | 0xFFFF)).map(|(name, m)| line(name, minutes(m as u64), ""))).collect()
}

const PASSED: &str = "Sem erros";

/// O registro dos autotestes de um disco ATA, do mais novo para o mais antigo.
pub fn ata_selftests(page: &[u8]) -> Vec<Line> {
    if !smart_page_valid(page) {
        return Vec::new();
    }
    let latest = page[508] as usize;
    if !(1..=21).contains(&latest) {
        return vec![line("Autotestes", "nenhum até agora", "")];
    }
    (0..21)
        .map(|back| (latest + 20 - back) % 21)
        .map(|slot| &page[2 + slot * 24..26 + slot * 24])
        .take_while(|entry| entry.iter().any(|b| *b != 0))
        .enumerate()
        .map(|(order, entry)| {
            let kind = match entry[0] & 0x7F {
                1 => "Curto",
                2 => "Completo",
                3 => "De transporte",
                4 => "Seletivo",
                _ => "Do fabricante",
            };
            let failed = "Falhou: faça uma cópia do que importa";
            let result = match entry[1] >> 4 {
                0 => PASSED,
                1 => "Cancelado",
                2 => "Interrompido",
                3..=8 => failed,
                15 => "Em andamento",
                _ => "Sem resultado",
            };
            let mut detail = vec![format!("com {} h de uso", thousands(u16_at(entry, 2) as u64))];
            if result == failed && u32_at(entry, 5) != u32::MAX {
                detail.push(format!("setor {}", thousands(u32_at(entry, 5) as u64)));
            }
            line(format!("Autoteste {}: {kind}", order + 1), result, detail.join(" · "))
        })
        .collect()
}

// --- Identificação dos NVMe ------------------------------------------------------------------

/// A identificação do controlador de um NVMe (4096 bytes).
pub struct Nvme(Vec<u8>);

impl Nvme {
    pub fn new(page: Vec<u8>) -> Option<Self> {
        (page.len() == 4096 && u16_at(&page, 0) != 0 && page[24..64].iter().any(|b| b.is_ascii_alphanumeric())).then_some(Self(page))
    }

    fn byte(&self, at: usize) -> u8 {
        self.0[at]
    }

    /// O número de série que o fabricante gravou: 20 letras a partir da quarta.
    pub fn serial(&self) -> String {
        ascii_at(&self.0[4..24], 0)
    }

    /// Kelvin em °C; 0 = não informa.
    fn celsius(&self, at: usize) -> Option<String> {
        Some(u16_at(&self.0, at)).filter(|kelvin| *kelvin > 200).map(|kelvin| format!("{} °C", kelvin as i32 - 273))
    }

    pub fn connection(&self) -> Vec<Line> {
        let version = u32_at(&self.0, 80);
        let mut out = Vec::new();
        if version != 0 {
            let tail = if version & 0xFF != 0 { format!(".{}", version & 0xFF) } else { String::new() };
            out.push(line("Norma", format!("NVMe {}.{}{tail}", version >> 16, version >> 8 & 0xFF), ""));
        }
        let commands = u16_at(&self.0, 514);
        if commands != 0 {
            out.push(line("Fila de comandos", thousands(commands as u64), "pedidos ao mesmo tempo"));
        }
        // Em potências de duas páginas de 4 KB, a menor que os controladores usam.
        let maker = |at: usize| format!("{:04X}", u16_at(&self.0, at));
        out.push(line("Fabricante no PCI", maker(0), if maker(0) == maker(2) { String::new() } else { format!("montado por {}", maker(2)) }));
        let oui = u32_at(&self.0, 73) & 0xFF_FFFF;
        if oui != 0 && oui != 0xFF_FFFF {
            let name = registered(oui);
            let code = format!("{:02X}-{:02X}-{:02X}", oui >> 16, oui >> 8 & 0xFF, oui & 0xFF);
            out.push(if name.is_empty() { line("Fabricante no IEEE", code, "") } else { line("Fabricante no IEEE", name, code) });
        }
        out.push(line("Número do controlador", u16_at(&self.0, 78), ""));
        if (1..=20).contains(&self.byte(77)) {
            out.push(line("Maior transferência", bytes(4096.0 * (1u64 << self.byte(77)) as f64), ""));
        }
        out
    }

    pub fn body(&self) -> Vec<Line> {
        let mut out = Vec::new();
        let (total, free) = (u64_at(&self.0, 280), u64_at(&self.0, 296));
        if total != 0 {
            out.push(line("Capacidade do controlador", amount(total as f64), exact(total)));
            out.push(line("Fora de qualquer divisão", if free == 0 { "nada".to_string() } else { amount(free as f64) }, ""));
        }
        let spaces = u32_at(&self.0, 516);
        if spaces != 0 {
            out.push(line("Divisões possíveis (namespaces)", thousands(spaces as u64), ""));
        }
        out
    }

    pub fn features(&self) -> Vec<Line> {
        let (admin, io, cache) = (u16_at(&self.0, 256), u16_at(&self.0, 520), self.byte(525));
        let mut out = vec![
            line("TRIM no disco", yes_no(io & 4 != 0), ""),
            line("Cache de gravação no disco", yes_no(cache & 1 != 0), ""),
            line("Gravação de zeros", yes_no(io & 8 != 0), "zera uma área sem enviar os dados"),
            line("Autoteste", yes_no(admin & 16 != 0), Some(u16_at(&self.0, 316)).filter(|m| *m != 0).map_or(String::new(), |m| format!("o completo leva {}", minutes(m as u64)))),
            line("Criptografia própria (TCG)", yes_no(admin & 1 != 0), "se aceita os comandos de segurança"),
        ];
        let wipes = u32_at(&self.0, 328);
        let ways: Vec<&str> = [(1, "troca da chave"), (2, "apagamento dos blocos"), (4, "regravação")].into_iter().filter(|(bit, _)| wipes & bit != 0).map(|(_, name)| name).collect();
        out.push(line("Limpeza total (sanitize)", yes_no(!ways.is_empty()), ways.join(", ")));
        // Formatar sempre pode apagar os dados; os outros bits dizem como e até onde.
        let (formats, how) = (admin & 2 != 0, self.byte(524));
        let mut parts = vec!["apagamento dos blocos"];
        parts.extend((how & 4 != 0).then_some("troca da chave"));
        parts.extend((how & 3 != 0).then_some("atinge todas as divisões do disco"));
        out.push(line("Apagar ao formatar (Format NVM)", yes_no(formats), if formats { parts.join(", ") } else { String::new() }));
        out.push(line("Várias divisões (namespaces)", yes_no(admin & 8 != 0), ""));
        let slots = self.byte(260) >> 1 & 7;
        if slots > 0 {
            out.push(line("Lugares para firmware", slots, if self.byte(260) & 0x10 != 0 { "troca de versão sem reiniciar" } else { "a troca de versão pede reinício" }));
        }
        let others: Vec<&str> = [(io & 1 != 0, "comparar"), (io & 128 != 0, "conferir sem ler"), (io & 32 != 0, "reservar"), (io & 2 != 0, "marcar setor como ilegível"), (io & 64 != 0, "guardar a hora")].into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect();
        out.push(line("Outros comandos aceitos", if others.is_empty() { "nenhum".to_string() } else { others.join(", ") }, ""));
        let logs = self.byte(261);
        out.push(line("Registro permanente de eventos", yes_no(logs & 16 != 0), ""));
        out.push(line("Telemetria para o fabricante", yes_no(logs & 8 != 0), "o SSD guarda dados de diagnóstico; o programa não os lê nem envia"));
        let (wanted, least) = (u32_at(&self.0, 272) as f64 * 4096.0, u32_at(&self.0, 276) as f64 * 4096.0);
        let detail = if wanted > 0.0 { format!("pede {}, com {} já funciona", bytes(wanted), bytes(least)) } else { "o SSD tem a própria memória ou dispensa a do computador".to_string() };
        out.push(line("Usa a RAM do computador (HMB)", yes_no(wanted > 0.0), detail));
        out
    }

    /// O que esquenta e o que gasta: limites e estados de energia.
    pub fn power(&self) -> Vec<Line> {
        let mut out = Vec::new();
        for (name, at) in [("Temperatura de alerta", 266), ("Temperatura crítica", 268), ("Menor limite ajustável", 324), ("Maior limite ajustável", 326)] {
            out.extend(self.celsius(at).map(|text| line(name, text, "")));
        }
        out.push(line("Troca de estado sozinho (APST)", yes_no(self.byte(265) & 1 != 0), ""));
        let (back, off) = (u32_at(&self.0, 84), u32_at(&self.0, 88));
        if back != 0 || off != 0 {
            out.push(line("Corte de energia com o PC ligado (RTD3)", "Sim", format!("desliga em {} µs, volta em {} µs", thousands(off as u64), thousands(back as u64))));
        }
        for state in 0..=(self.byte(263) as usize).min(31) {
            let d = &self.0[2048 + state * 32..2080 + state * 32];
            let scale = if d[3] & 1 != 0 { 1e-4 } else { 1e-2 };
            let watts = u16_at(d, 0) as f64 * scale;
            let mut detail = vec![if d[3] & 2 != 0 { "em repouso".to_string() } else { "trabalhando".to_string() }];
            let micros = |at: usize| thousands(u32_at(d, at) as u64);
            if u32_at(d, 4) != 0 || u32_at(d, 8) != 0 {
                detail.push(format!("entra em {} µs, sai em {} µs", micros(4), micros(8)));
            }
            let plain = |watts: f64| if watts < 1.0 { format!("{watts:.3}") } else { format!("{watts:.2}") }.replace('.', ",");
            // O consumo medido parado e sob carga; a escala de cada um vem no byte de cima.
            let measured = |at: usize| {
                let scale = match d[at + 2] >> 6 {
                    1 => 1e-4,
                    2 => 1e-2,
                    _ => return None,
                };
                Some(u16_at(d, at) as f64 * scale).filter(|watts| *watts > 0.0).map(plain)
            };
            detail.extend(measured(16).map(|watts| format!("parado, {watts} W")));
            detail.extend(measured(20).map(|watts| format!("sob carga, {watts} W")));
            let text = if watts == 0.0 { "consumo não informado".to_string() } else { format!("até {} W", plain(watts)) };
            out.push(line(format!("Estado de energia {state}"), text, detail.join(" · ")));
        }
        out
    }

    /// Pede um pedaço da RAM do computador?
    pub fn wants_memory(&self) -> bool {
        u32_at(&self.0, 272) != 0
    }

    /// Quantos erros o registro guarda.
    pub fn error_slots(&self) -> usize {
        self.byte(262) as usize + 1
    }

    pub fn wipes(&self) -> bool {
        u32_at(&self.0, 328) & 7 != 0
    }

    /// Aceita o autoteste (e então guarda o registro dele)?
    pub fn tests_itself(&self) -> bool {
        u16_at(&self.0, 256) & 16 != 0
    }
}

/// A divisão (namespace) que o Windows vê como disco. Só vale se o tamanho dela
/// é o do disco.
pub fn namespace(page: &[u8], disk_bytes: u64) -> Vec<Line> {
    let formats = page.get(25).map_or(0, |n| *n as usize).min(63);
    let entry = |i: usize| (u16_at(page, 128 + i * 4), page.get(130 + i * 4).copied().unwrap_or(0) as u32, page.get(131 + i * 4).map_or(0, |b| b & 3));
    let current = page.get(26).map_or(0, |b| (b & 0xF) as usize | ((b >> 5 & 3) as usize) << 4);
    let (extra, power, _) = entry(current);
    if !(9..=16).contains(&power) || u64_at(page, 0).checked_mul(1 << power) != Some(disk_bytes) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let used = u64_at(page, 16) << power;
    if used != 0 && used <= disk_bytes {
        out.push(line("Em uso no SSD", amount(used as f64), if used == disk_bytes { "todo o espaço: muitos SSDs não informam o que está livre" } else { "o que o disco tem como gravado; o TRIM diminui" }));
    }
    let list: Vec<String> = (0..=formats)
        .map(entry)
        .filter(|(_, power, _)| (9..=16).contains(power))
        .map(|(extra, power, _)| if extra == 0 { (1u32 << power).to_string() } else { format!("{}+{extra}", 1u32 << power) })
        .collect();
    let best = (0..=formats).map(entry).filter(|(_, power, _)| (9..=16).contains(power)).min_by_key(|(.., rank)| *rank);
    let faster = best.filter(|(e, p, rank)| *rank < entry(current).2 && (*e, *p) != (extra, power)).map_or(String::new(), |(_, power, _)| format!("o próprio SSD diz render mais com {}", 1u32 << power));
    out.push(line("Setores possíveis, em bytes", list.join(", "), faster));
    out
}

/// Os últimos erros que um NVMe anotou (registro 1): 64 bytes cada um, do mais novo.
pub fn nvme_errors(page: &[u8]) -> Vec<Line> {
    let mut out = Vec::new();
    for (order, entry) in page.chunks_exact(64).take_while(|entry| u64_at(entry, 0) != 0).take(10).enumerate() {
        let status = u16_at(entry, 12) >> 1;
        let (family, code) = (status >> 8 & 7, status & 0xFF);
        let kind = match (family, code) {
            (2, 0x81) => "Setor ilegível",
            (2, _) => "Erro de dados",
            (0, 2) | (0, 1) | (1, _) => "Comando recusado",
            (0, 4) => "Erro na transferência",
            (0, 5) => "Interrompido por queda de energia",
            (3, _) => "Erro no caminho até o disco",
            _ => "Outro erro",
        };
        let mut detail = vec![format!("nº {} · código {family}/{code:02X}", thousands(u64_at(entry, 0)))];
        if family == 2 {
            detail.push(format!("setor {}", thousands(u64_at(entry, 16))));
        }
        out.push(line(format!("Erro {}", order + 1), kind, detail.join(" · ")));
    }
    if out.is_empty() && page.len() >= 64 {
        out.push(line("Erros anotados", "nenhum", ""));
    }
    out
}

/// Como terminou a última limpeza total (registro 81).
pub fn nvme_wipe(page: &[u8]) -> Option<Line> {
    let (progress, state) = (u16_at(page, 0), page.get(2)? & 7);
    let (text, detail) = match state {
        0 => ("nunca", String::new()),
        1 | 4 => ("Concluída", String::new()),
        2 => ("Em andamento", format!("{} %", progress as u32 * 100 / 65536)),
        3 => ("Falhou", String::new()),
        _ => return None,
    };
    Some(line("Última limpeza total", text, detail))
}

/// Os ajustes de agora: o cache (6), a troca de estado (12) e o calor (16).
pub fn nvme_settings(cache: Option<u32>, idle: Option<u32>, heat: Option<u32>) -> (Vec<Line>, Vec<Line>) {
    let switch = |on: u32| if on & 1 != 0 { "Ligado" } else { "Desligado" };
    let features = cache.map(|on| line("Cache de gravação agora", switch(on), "")).into_iter().collect();
    let mut power: Vec<Line> = idle.map(|on| line("Troca de estado agora (APST)", switch(on), "")).into_iter().collect();
    let celsius = |kelvin: u32| Some(kelvin).filter(|k| *k > 200).map(|k| format!("{} °C", k as i32 - 273));
    for (name, kelvin) in [("Começa a se conter em", heat.unwrap_or(0) >> 16), ("Contém-se de vez em", heat.unwrap_or(0) & 0xFFFF)] {
        power.extend(celsius(kelvin).map(|text| line(name, text, "o disco fica mais lento para esfriar")));
    }
    (features, power)
}

/// O pedaço da RAM que o Windows emprestou ao SSD (ajuste 13): `now` é a resposta curta e
/// `about` a página que a acompanha, com o tamanho em páginas de 4 KB.
pub fn borrowed_memory(now: u32, about: Option<&[u8]>) -> Line {
    // Nenhum SSD pede perto de 1 GB: acima disso a página não é a esperada.
    let size = about.filter(|_| now & 1 != 0).map(|d| u32_at(d, 0) as u64 * 4096).filter(|size| (1..=1 << 30).contains(size));
    match size {
        Some(size) => line("RAM do computador em uso agora (HMB)", bytes(size as f64), "o Windows a emprestou ao SSD, que guarda nela o mapa dos dados"),
        None => line("RAM do computador em uso agora (HMB)", yes_no(now & 1 != 0), if now & 1 != 0 { "" } else { "o SSD a pede, mas o Windows não a emprestou: ele fica mais lento" }),
    }
}

/// O dono de um número do registro público do IEEE, dos que fazem SSDs e controladores.
fn registered(oui: u32) -> &'static str {
    match oui {
        0x002538 | 0x18BFB3 => "Samsung",
        0x00A075 => "Micron",
        0x001B44 | 0x001E82 => "SanDisk",
        0x0014EE | 0x0090A9 => "Western Digital",
        0x000CCA => "HGST",
        0xACE42E => "SK hynix",
        0xACA32F | 0xC8D6B7 => "Solidigm",
        0x8CE38E => "KIOXIA",
        0x00080D => "Toshiba",
        0x000C50 => "Seagate",
        0x6479A7 => "Phison",
        0x486834 => "Silicon Motion",
        0x00E04C => "Realtek",
        0x40FE0D | 0x78BB88 => "Maxio",
        0xA84397 => "InnoGrit",
        0x005043 => "Marvell",
        0x0026B7 => "Kingston",
        0x707C18 => "ADATA",
        0x7C3548 => "Transcend",
        0x807B1E => "Corsair",
        0xA428B7 => "YMTC",
        0x50C68E => "Biwin",
        0x38F601 => "SSSTC",
        0x002303 => "Lite-On",
        0x24693E => "Innodisk",
        0x000E0B => "Netac",
        0x5CDFB8 => "Union Memory",
        0x806940 => "Lexar",
        0x8C1553 => "Memblaze",
        0xD8BC59 => "DapuStor",
        0x5CD2E4 => "Intel",
        _ => "",
    }
}

/// As versões de firmware que o NVMe guarda (registro 3).
pub fn firmware_slots(page: &[u8]) -> Option<Line> {
    let active = page.first()? & 7;
    let slots: Vec<String> = (1..=7)
        .map(|slot| (slot, ascii_at(page.get(slot * 8..slot * 8 + 8).unwrap_or_default(), 0)))
        .filter(|(_, text)| !text.is_empty())
        .map(|(slot, text)| if slot == active as usize { format!("{slot}: {text} (em uso)") } else { format!("{slot}: {text}") })
        .collect();
    (!slots.is_empty()).then(|| line("Firmware guardado", slots.join(", "), ""))
}

/// O registro dos autotestes de um NVMe (registro 6), já do mais novo ao mais antigo.
pub fn nvme_selftests(page: &[u8]) -> Vec<Line> {
    let mut out = Vec::new();
    if page.first().is_some_and(|now| now & 0xF != 0) {
        out.push(line("Autoteste", "Em andamento", format!("{} %", page.get(1).map_or(0, |b| b & 0x7F))));
    }
    let entries = (0..20).filter_map(|i| page.get(4 + i * 28..32 + i * 28)).filter(|entry| entry[0] & 0xF != 0xF && entry[0] >> 4 != 0);
    for (order, entry) in entries.enumerate() {
        let kind = match entry[0] >> 4 {
            1 => "Curto",
            2 => "Completo",
            _ => "Do fabricante",
        };
        let result = match entry[0] & 0xF {
            0 => PASSED,
            5..=7 => "Falhou: faça uma cópia do que importa",
            1..=4 | 8 | 9 => "Interrompido",
            _ => "Sem resultado",
        };
        let mut detail = vec![format!("com {} h de uso", thousands(u64_at(entry, 4)))];
        if matches!(entry[0] & 0xF, 5..=7) {
            if entry[1] != 0 {
                detail.push(format!("na etapa {}", entry[1]));
            }
            // Só vale o que o próprio registro marca como preenchido.
            if entry[2] & 2 != 0 {
                detail.push(format!("setor {}", thousands(u64_at(entry, 16))));
            }
        }
        out.push(line(format!("Autoteste {}: {kind}", order + 1), result, detail.join(" · ")));
    }
    if out.is_empty() {
        out.push(line("Autotestes", "nenhum até agora", ""));
    }
    out
}

// --- Partições ---------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Partition {
    pub number: u32,
    pub start: u64,
    pub length: u64,
    pub kind: String,
    /// O identificador dela na GPT; "" na MBR.
    pub id: String,
    /// O nome gravado na tabela, os atributos, o código do tipo.
    pub notes: Vec<String>,
}

#[derive(Default)]
pub struct Layout {
    /// "GPT", "MBR" ou "" (sem tabela).
    pub style: &'static str,
    /// O identificador do disco na tabela.
    pub id: String,
    pub partitions: Vec<Partition>,
}

fn guid_at(d: &[u8], at: usize) -> GUID {
    let mut tail = [0; 8];
    if let Some(bytes) = d.get(at + 8..at + 16) {
        tail.copy_from_slice(bytes);
    }
    GUID::from_values(u32_at(d, at), u16_at(d, at + 4), u16_at(d, at + 6), tail)
}

fn gpt_kind(kind: GUID) -> &'static str {
    match kind.to_u128() {
        0xC12A7328_F81F_11D2_BA4B_00A0C93EC93B => "Sistema EFI (inicialização)",
        0xE3C9E316_0B5C_4DB8_817D_F92DF00215AE => "Reservada da Microsoft",
        0xEBD0A0A2_B9E5_4433_87C0_68B6B72699C7 => "Dados",
        0xDE94BBA4_06D1_4D40_A16A_BFD50179D6AC => "Recuperação do Windows",
        0x5808C8AA_7E8F_42E0_85D2_E1E90434CFB3 | 0xAF9B60A0_1431_4F62_BC68_3311714A69AD => "Disco dinâmico",
        0xE75CAF8F_F680_4CEE_AFA3_B001E56EFC2D => "Espaços de Armazenamento",
        0x0FC63DAF_8483_4772_8E79_3D69D8477DE4 | 0x4F68BCE3_E8CD_4DB1_96E7_FBCAF984B709 => "Linux",
        0x0657FD6D_A4AB_43C4_84E5_0933C84B4F4F => "Linux swap",
        0xE6D6D379_F507_44C2_A23C_238F2A3DF928 => "Linux LVM",
        0xA19D880F_05FC_4D3B_A006_743F0F84911E => "Linux RAID",
        0xBC13C2FF_59E6_4262_A352_B275FD6F7172 => "Linux /boot",
        0x48465300_0000_11AA_AA11_00306543ECAC => "macOS HFS+",
        0x7C3457EF_0000_11AA_AA11_00306543ECAC => "macOS APFS",
        0x21686148_6449_6E6F_744E_656564454649 => "BIOS boot",
        _ => "Outro",
    }
}

fn mbr_kind(kind: u8) -> &'static str {
    match kind {
        0x01 => "FAT12",
        0x04 | 0x06 | 0x0E => "FAT16",
        0x05 | 0x0F => "Estendida",
        0x07 => "NTFS ou exFAT",
        0x0B | 0x0C => "FAT32",
        0x27 => "Recuperação do Windows",
        0x42 => "Disco dinâmico",
        0x82 => "Linux swap",
        0x83 => "Linux",
        0x8E => "Linux LVM",
        0xAF => "macOS HFS+",
        0xEE => "Proteção da GPT",
        0xEF => "Sistema EFI (inicialização)",
        0xFD => "Linux RAID",
        _ => "Outro",
    }
}

/// `DRIVE_LAYOUT_INFORMATION_EX`: o cabeçalho de 48 bytes e 144 por partição.
pub fn layout(d: &[u8]) -> Layout {
    let style = match u32_at(d, 0) {
        0 => "MBR",
        1 => "GPT",
        _ => "",
    };
    let count = (u32_at(d, 4) as usize).min(d.len().saturating_sub(48) / 144);
    let id = match style {
        "GPT" => format!("{:?}", guid_at(d, 8)),
        "MBR" => format!("{:08X}", u32_at(d, 8)),
        _ => String::new(),
    };
    let partitions = (0..count)
        .map(|i| &d[48 + i * 144..192 + i * 144])
        // Os lugares vazios da tabela MBR vêm com o tipo 0.
        .filter(|p| u64_at(p, 16) > 0 && (u32_at(p, 0) != 0 || p[32] != 0))
        .map(|p| {
            let mut notes = Vec::new();
            let kind = if u32_at(p, 0) == 1 {
                let kind = guid_at(p, 32);
                notes.push(utf16(&p[72..144]));
                let flags = u64_at(p, 64);
                for (bit, name) in [(0, "o computador precisa dela"), (60, "somente leitura"), (62, "oculta"), (63, "sem letra automática")] {
                    if flags & (1 << bit) != 0 {
                        notes.push(name.to_string());
                    }
                }
                if gpt_kind(kind) == "Outro" {
                    notes.push(format!("{kind:?}"));
                }
                gpt_kind(kind)
            } else {
                if p[33] != 0 {
                    notes.push("ativa (é dela que o BIOS parte)".to_string());
                }
                notes.push(format!("0x{:02X}", p[32]));
                mbr_kind(p[32])
            };
            notes.retain(|note| !note.is_empty());
            let id = if u32_at(p, 0) == 1 { format!("{:?}", guid_at(p, 48)) } else { String::new() };
            Partition { id, number: u32_at(p, 24), start: u64_at(p, 8), length: u64_at(p, 16), kind: kind.to_string(), notes }
        })
        .collect::<Vec<_>>();
    Layout { style, id, partitions }
}

/// O espaço do disco que não está em partição nenhuma.
pub fn unallocated(layout: &Layout, disk_bytes: u64) -> u64 {
    // As estendidas só embrulham as lógicas, que também estão na lista.
    let mut taken: Vec<(u64, u64)> = layout.partitions.iter().map(|p| (p.start, p.start + p.length)).collect();
    taken.sort_unstable();
    let (mut free, mut at) = (0, 0);
    for (start, end) in taken {
        free += start.saturating_sub(at);
        at = at.max(end);
    }
    free + disk_bytes.saturating_sub(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(lines: &'a [Line], item: &str) -> &'a str {
        lines.iter().find(|l| l.item == item).map_or("(nada)", |l| l.value.as_str())
    }

    fn words(set: &[(usize, u16)]) -> Vec<u8> {
        let mut page = vec![0u8; 512];
        for (index, word) in set {
            page[index * 2..index * 2 + 2].copy_from_slice(&word.to_le_bytes());
        }
        page
    }

    #[test]
    fn identificacao_de_um_hd() {
        let page = words(&[
            (0, 0x0040), (21, 0x8000), (59, 0x5000), (69, 2), (75, 31), (76, 0x010E), (77, 0x0004), (80, 0x07F0), (82, 0x0461 | 1), (83, 0x4008),
            (85, 0x0061), (86, 0x0008), (91, 0x0080), (128, 0x0009), (168, 2), (217, 7200), (222, 0x10FF),
        ]);
        let ata = Ata::new(page.clone()).unwrap();
        assert_eq!((ata.rpm(), ata.solid()), (Some(7200), false));
        let (body, link, features) = (ata.body(), ata.connection(), ata.features());
        assert_eq!([value(&body, "Rotação"), value(&body, "Formato físico"), value(&body, "Memória cache")], ["7.200 rpm", "3,5 polegadas", "16,0 MB"]);
        assert_eq!([value(&link, "Velocidade negociada"), value(&link, "Velocidade máxima"), value(&link, "Norma")], ["3 Gb/s", "6 Gb/s", "ACS-3"]);
        assert!(link[0].detail.starts_with("abaixo do que"));
        assert_eq!(value(&link, "Fila de comandos (NCQ)"), "32");
        assert_eq!([value(&features, "Cache de gravação"), value(&features, "Senha do disco"), value(&features, "Área oculta (HPA)")], ["Ligado", "Sem senha", "Sim"]);
        assert_eq!([value(&features, "Gravação em faixas (SMR)"), value(&features, "Limpeza total (sanitize)"), value(&features, "TRIM no disco")], ["Sim", "Sim", "(nada)"]);
        let old = Ata::new(words(&[(0, 0x0040), (88, 0x203F)])).unwrap().connection();
        assert_eq!((value(&old, "Modo de transferência"), old[0].detail.as_str()), ("UDMA 5", "até 100 MB/s"));
        // Soma errada, página vazia ou um CD: não é um disco.
        let mut bad = page;
        bad[510] = 0xA5;
        assert!(Ata::new(bad).is_none() && Ata::new(vec![0; 512]).is_none() && Ata::new(words(&[(0, 0x85C0)])).is_none());
    }

    #[test]
    fn corpo_de_um_sas() {
        let lines = scsi_body(&[0, 0xB1, 0, 0x3C, 0x2A, 0x30, 0, 3]);
        assert_eq!([value(&lines, "Rotação"), value(&lines, "Formato físico")], ["10.800 rpm", "2,5 polegadas"]);
        assert!(scsi_body(&[]).is_empty() && scsi_body(&[0, 0xB1, 0, 0x3C, 0, 1, 0, 0]).is_empty());
    }

    #[test]
    fn area_oculta_e_senha() {
        // 48 bits, 2.000.000 setores à vista; a senha existe e a mestra é a da fábrica.
        let ata = Ata::new(words(&[(0, 0x40), (82, 0x0400), (83, 0x4400), (89, 60), (90, 0x8000 | 90), (92, 0xFFFE), (100, 0x8480), (101, 0x1E), (128, 0x21)])).unwrap();
        assert_eq!(ata.asks_native().unwrap()[6], 0x27);
        assert_eq!([ata.hidden(1_999_999).unwrap().value, ata.hidden(2_999_999).unwrap().value], ["nenhum", "512 MB"]);
        // Menos do que mostra, ou um absurdo: não vale.
        assert!(ata.hidden(99).is_none() && ata.hidden(u64::MAX).is_none() && ata.hidden(1 << 40).is_none());
        let features = ata.features();
        assert_eq!([value(&features, "Senha mestra"), value(&features, "Duração do apagamento seguro"), value(&features, "Duração do apagamento reforçado")], ["A da fábrica", "2 h", "3 h"]);
        let old = Ata::new(words(&[(0, 0x40), (60, 1000), (106, 0x5000), (117, 2048), (119, 0x4000)])).unwrap();
        assert!(old.asks_native().is_none() && old.sector() == 4096 && ata.sector() == 512);
        assert_eq!(Ata::new(words(&[(0, 0x40), (119, 0x4100)])).unwrap().asks_native().unwrap()[6], 0x78);
    }

    #[test]
    fn registros_de_erros_e_calor() {
        let seal = |mut page: Vec<u8>| {
            page[511] = 0;
            page[511] = 0u8.wrapping_sub(page.iter().fold(0, |sum: u8, b| sum.wrapping_add(*b)));
            page
        };
        let put = |page: &mut Vec<u8>, at: usize, bytes: &[u8]| page[at..at + bytes.len()].copy_from_slice(bytes);
        // Dois erros; o mais novo é o do segundo lugar.
        let mut page = vec![0u8; 512];
        page[1] = 2;
        put(&mut page, 62, &[0, 0x84, 0, 0, 0, 0, 0, 0x51]);
        put(&mut page, 62 + 90, &[0, 0x40, 1, 0x10, 0x27, 0, 0xE0, 0x51]);
        put(&mut page, 62 + 90 + 28, &500u16.to_le_bytes());
        put(&mut page, 452, &7u16.to_le_bytes());
        let errors = ata_errors(&seal(page));
        assert_eq!([value(&errors, "Erros anotados"), value(&errors, "Erro 1"), value(&errors, "Erro 2"), value(&errors, "Erro 3")], ["7", "Setor ilegível", "Erro no cabo (CRC)", "(nada)"]);
        assert_eq!(errors[1].detail, "com 500 h de uso · setor 10.000");
        assert!(ata_errors(&[1; 100]).is_empty());

        let mut page = vec![0u8; 512];
        put(&mut page, 0, &3u16.to_le_bytes());
        put(&mut page, 200, &[36, 21, 44, (-3i8) as u8, 58, 0, 9]);
        let heat = ata_heat(&page);
        assert_eq!([value(&heat, "Máxima desta vez"), value(&heat, "Mínima desta vez"), value(&heat, "Temperatura mais alta"), value(&heat, "Temperatura mais baixa"), value(&heat, "Vezes acima do limite")], ["44 °C", "21 °C", "58 °C", "-3 °C", "9"]);
        page[200] = 0x80;
        assert!(ata_heat(&page).is_empty());

        let mut page = vec![0u8; 512];
        (page[367], page[372], page[373]) = (0x10, 2, 0xFF);
        put(&mut page, 375, &600u16.to_le_bytes());
        page[363] = 0xF3;
        let times = ata_test_times(&seal(page));
        assert_eq!((times[0].item.as_str(), times[0].detail.as_str()), ("Autoteste", "faltam 30 %"));
        assert_eq!([value(&times, "Duração do autoteste curto"), value(&times, "Duração do autoteste completo"), value(&times, "Duração do autoteste de transporte")], ["2 min", "10 h", "(nada)"]);

        let mut log = vec![0u8; 256];
        put(&mut log, 0, &12u64.to_le_bytes());
        put(&mut log, 12, &((0x281u16) << 1).to_le_bytes());
        put(&mut log, 16, &4096u64.to_le_bytes());
        put(&mut log, 64, &11u64.to_le_bytes());
        put(&mut log, 76, &(2u16 << 1).to_le_bytes());
        let errors = nvme_errors(&log);
        assert_eq!((errors.len(), value(&errors, "Erro 1"), value(&errors, "Erro 2")), (2, "Setor ilegível", "Comando recusado"));
        assert_eq!(errors[0].detail, "nº 12 · código 2/81 · setor 4.096");
        assert_eq!(value(&nvme_errors(&[0; 64]), "Erros anotados"), "nenhum");
        assert_eq!(nvme_wipe(&[0, 128, 2, 0]).unwrap().detail, "50 %");
        let hmb = borrowed_memory(1, Some(&[0, 0x40, 0, 0]));
        assert_eq!([hmb.value.as_str(), &borrowed_memory(1, None).value, &borrowed_memory(0, Some(&[0, 0x40, 0, 0])).value], ["64,0 MB", "Sim", "Não"]);
        assert_eq!([registered(0x002538), registered(0x123456)], ["Samsung", ""]);
        let (features, power) = nvme_settings(Some(1), Some(0), Some(355 << 16 | 0));
        assert_eq!([value(&features, "Cache de gravação agora"), value(&power, "Troca de estado agora (APST)"), value(&power, "Começa a se conter em"), value(&power, "Contém-se de vez em")], ["Ligado", "Desligado", "82 °C", "(nada)"]);
    }

    #[test]
    fn identificacao_de_um_nvme() {
        let mut page = vec![0u8; 4096];
        page[0..2].copy_from_slice(&0x144Du16.to_le_bytes());
        page[24..31].copy_from_slice(b"Samsung");
        page[77] = 7;
        page[80..84].copy_from_slice(&0x0001_0400u32.to_le_bytes());
        page[256..258].copy_from_slice(&0x17u16.to_le_bytes());
        page[263] = 1;
        page[265] = 1;
        page[266..268].copy_from_slice(&(273u16 + 82).to_le_bytes());
        page[272..276].copy_from_slice(&16384u32.to_le_bytes());
        page[276..280].copy_from_slice(&4096u32.to_le_bytes());
        page[316..318].copy_from_slice(&35u16.to_le_bytes());
        page[328] = 2;
        page[520..522].copy_from_slice(&0x5Fu16.to_le_bytes());
        page[2048..2050].copy_from_slice(&825u16.to_le_bytes());
        page[2080..2082].copy_from_slice(&50u16.to_le_bytes());
        page[2083] = 3;
        page[2084..2088].copy_from_slice(&2000u32.to_le_bytes());
        page[2088..2092].copy_from_slice(&1200u32.to_le_bytes());
        // Medidos: 45 centésimos de watt parado e 6 W trabalhando.
        page[2064..2067].copy_from_slice(&[45, 0, 0x80]);
        page[2068..2071].copy_from_slice(&[0x58, 2, 0x80]);
        page[4..13].copy_from_slice(b"S6B0NL0W1");
        let nvme = Nvme::new(page).unwrap();
        assert_eq!(nvme.serial(), "S6B0NL0W1");
        assert_eq!([value(&nvme.connection(), "Norma"), value(&nvme.connection(), "Maior transferência")], ["NVMe 1.4", "512 KB"]);
        let features = nvme.features();
        assert_eq!([value(&features, "TRIM no disco"), value(&features, "Autoteste"), value(&features, "Usa a RAM do computador (HMB)")], ["Sim"; 3]);
        let power = nvme.power();
        assert_eq!([value(&power, "Temperatura de alerta"), value(&power, "Temperatura crítica")], ["82 °C", "(nada)"]);
        assert_eq!([value(&power, "Estado de energia 0"), value(&power, "Estado de energia 1")], ["até 8,25 W", "até 0,005 W"]);
        assert!(power[power.len() - 2].detail.ends_with("parado, 0,450 W · sob carga, 6,00 W"), "{power:?}");
        assert!(power.last().unwrap().detail.ends_with("entra em 2.000 µs, sai em 1.200 µs"));
        assert!(Nvme::new(vec![0; 4096]).is_none());
    }

    #[test]
    fn divisao_de_um_nvme() {
        let mut page = vec![0u8; 4096];
        page[0..8].copy_from_slice(&1000u64.to_le_bytes());
        page[16..24].copy_from_slice(&250u64.to_le_bytes());
        page[25] = 1;
        page[128..136].copy_from_slice(&[0, 0, 9, 2, 0, 0, 12, 1]);
        let lines = namespace(&page, 512_000);
        assert_eq!([value(&lines, "Setores possíveis, em bytes"), lines[1].detail.as_str()], ["512, 4096", "o próprio SSD diz render mais com 4096"]);
        // De outro disco: não vale.
        assert!(namespace(&page, 1_000_000).is_empty() && namespace(&[], 0).is_empty());
        let mut slots = vec![0u8; 512];
        slots[0] = 2;
        slots[8..13].copy_from_slice(b"1.0  ");
        slots[16..19].copy_from_slice(b"2.0");
        assert_eq!(firmware_slots(&slots).unwrap().value, "1: 1.0, 2: 2.0 (em uso)");
    }

    #[test]
    fn autotestes() {
        let mut page = vec![0u8; 512];
        page[2..6].copy_from_slice(&[1, 0, 0x10, 0x27]);
        page[26..30].copy_from_slice(&[2, 0x70, 0x11, 0x27]);
        page[31..35].copy_from_slice(&1234u32.to_le_bytes());
        page[508] = 2;
        page[511] = 0u8.wrapping_sub(page.iter().fold(0, |sum, b| sum.wrapping_add(*b)));
        let tests = ata_selftests(&page);
        assert_eq!(tests.iter().map(|l| l.item.as_str()).collect::<Vec<_>>(), ["Autoteste 1: Completo", "Autoteste 2: Curto"]);
        assert!(tests[0].value.starts_with("Falhou") && tests[0].detail.ends_with("setor 1.234") && tests[1].value == PASSED);
        let mut log = vec![0u8; 564];
        (4..564).step_by(28).for_each(|at| log[at] = 0x0F);
        assert_eq!(nvme_selftests(&log)[0].value, "nenhum até agora");
        log[4] = 0x20;
        log[8] = 100;
        assert_eq!((nvme_selftests(&log)[0].item.as_str(), nvme_selftests(&log)[0].detail.as_str()), ("Autoteste 1: Completo", "com 100 h de uso"));
        // O que falhou diz onde, quando sabe.
        (log[4], log[5], log[6]) = (0x27, 3, 2);
        log[20..24].copy_from_slice(&5000u32.to_le_bytes());
        assert_eq!(nvme_selftests(&log)[0].detail, "com 100 h de uso · na etapa 3 · setor 5.000");
    }

    #[test]
    fn estatisticas_da_norma() {
        let mut log = vec![0u8; 4096];
        let mut put = |page: usize, at: usize, value: u64| {
            log[page * 512] = 1;
            log[page * 512 + 2] = page as u8;
            log[page * 512 + at..page * 512 + at + 8].copy_from_slice(&value.to_le_bytes());
        };
        put(7, 8, 0xC0 << 56 | 12);
        put(5, 40, 0xC0 << 56 | 0xFB);
        // Existe mas ainda não vale.
        put(1, 16, 0x80 << 56 | 99);
        put(1, 24, 0xC0 << 56 | 2_000_000_000);
        put(1, 72, 0xC0 << 56 | 40);
        put(3, 64, 0xC0 << 56 | 2);
        assert_eq!([value(&ata_statistics(&log, 512), "Total gravado"), value(&ata_statistics(&log, 4096), "Total gravado")], ["1,02 TB", "8,19 TB"]);
        let lines = ata_statistics(&log, 512);
        assert_eq!([value(&lines, "Esforço comparado ao previsto"), value(&lines, "Recolhimentos de emergência")], ["40 %", "2"]);
        assert_eq!([value(&lines, "Vida útil usada"), value(&lines, "Temperatura mais baixa"), value(&lines, "Tempo ligado")], ["12 %", "-5 °C", "(nada)"]);
        assert!(ata_statistics(&[], 512).is_empty());
    }

    #[test]
    fn tabela_de_particoes() {
        let mut d = vec![0u8; 48 + 144 * 2];
        d[0] = 1;
        d[4] = 2;
        let efi = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];
        for (i, start) in [1u64 << 20, 200 << 20].into_iter().enumerate() {
            let p = 48 + i * 144;
            d[p] = 1;
            d[p + 8..p + 16].copy_from_slice(&start.to_le_bytes());
            d[p + 16..p + 24].copy_from_slice(&(100u64 << 20).to_le_bytes());
            d[p + 24] = i as u8 + 1;
            d[p + 32..p + 48].copy_from_slice(&efi);
            d[p + 64] = 1;
            d[p + 72] = b'E';
        }
        let found = layout(&d);
        assert_eq!((found.style, found.partitions.len()), ("GPT", 2));
        assert_eq!((found.partitions[0].kind.as_str(), found.partitions[0].notes.join("|").as_str()), ("Sistema EFI (inicialização)", "E|o computador precisa dela"));
        // 1 MB no começo, 99 entre as duas e 100 no fim.
        assert_eq!(unallocated(&found, 400 << 20), 200 << 20);
        let mut mbr = vec![0u8; 48 + 144 * 4];
        mbr[4] = 4;
        mbr[8] = 0xEF;
        mbr[48 + 16] = 9;
        mbr[48 + 32] = 7;
        mbr[48 + 33] = 1;
        let found = layout(&mbr);
        assert_eq!((found.style, found.id.as_str(), found.partitions.len(), found.partitions[0].kind.as_str()), ("MBR", "000000EF", 1, "NTFS ou exFAT"));
        assert!(layout(&[]).partitions.is_empty());
    }

    #[test]
    fn formato_dos_setores() {
        assert_eq!([sector_format(512, 512), sector_format(512, 4096), sector_format(4096, 4096), sector_format(520, 520)], ["512n", "512e", "4Kn", ""]);
    }
}
