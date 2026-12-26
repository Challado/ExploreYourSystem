//! A página "GPU e DirectX": as placas de vídeo, as telas, os monitores e o que o OpenGL e o
//! DirectX dizem. A placa e o driver vêm do registro; a ficha do monitor, da que o Windows
//! guardou; o OpenGL e o DirectX respondem num processo à parte (`probe.rs`).

mod edid;
mod probe;

pub use probe::{FLAG as PROBE, run as run_probe};

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::disks::{Line, item, line, node};
use crate::hardware::devices::{self, DISPLAY, Device, Kind};
use crate::pages::Row;
use crate::reg::Key;
use crate::sensors::board::{Bus, Ports};
use crate::sys::{u16_at, u32_at, u64_at, windows};
use crate::text::*;
use crate::win::*;

const CHIP: &str = "Chip e memória";
const DRIVER: &str = "Driver";
const PLACE: &str = "Barramento";
const APIS: &str = "OpenGL e DirectX";

/// Uma coisa da página: a chave, o nome e as linhas, cada uma no seu assunto; "" é direto
/// debaixo dela.
#[derive(Default)]
struct Sheet {
    key: String,
    name: String,
    lines: Vec<Line>,
}

#[derive(Default)]
pub struct Gpu {
    cards: Option<Vec<Sheet>>,
    monitors: Vec<Sheet>,
    /// Os modos de cada tela: perguntados uma vez, com o resto.
    modes: Vec<Vec<Line>>,
    probe: probe::Probe,
    /// Pode usar as portas (95, 98 e Me, com o consentimento da pessoa)?
    pub direct: bool,
}

// --- As placas -------------------------------------------------------------------------------

/// `DISPLAY_DEVICE`: uma saída de uma placa.
struct Output {
    screen: String,
    flags: u32,
    id: String,
    key: String,
}

fn outputs() -> Vec<Output> {
    (0..16)
        .map_while(|index| {
            let mut d = [0u8; 424];
            d[..4].copy_from_slice(&424u32.to_le_bytes());
            let text = |d: &[u8], from: usize, to: usize| from_page(&d[from..to]).trim().to_string();
            (unsafe { EnumDisplayDevicesA(0, index, d.as_mut_ptr(), 0) } != 0).then(|| Output { screen: text(&d, 4, 36), flags: u32_at(&d, 164), id: text(&d, 168, 296), key: rooted(&text(&d, 296, 424)).to_string() })
        })
        // 8 = o espelho de um programa de acesso remoto: não é placa.
        .filter(|output| output.flags & 8 == 0)
        .collect()
}

/// "\Registry\Machine\System\…" → "System\…".
fn rooted(path: &str) -> &str {
    let root = "\\Registry\\Machine\\";
    if path.get(..root.len()).is_some_and(|start| start.eq_ignore_ascii_case(root)) { &path[root.len()..] } else { path }
}

/// O que um driver do NT anota: um texto ou, em alguns, o mesmo texto guardado como bytes.
fn noted(key: &Key, name: &str) -> String {
    let (kind, data) = key.bytes(name).unwrap_or_default();
    let raw = if kind == 3 {
        let units: Vec<u16> = data.chunks_exact(2).map(|c| u16_at(c, 0)).take_while(|c| *c != 0).collect();
        String::from_utf16_lossy(&units)
    } else {
        key.text(name).unwrap_or_default()
    };
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A memória da placa: a documentação fala em MB, e os drivers gravam em bytes. Só vale o que
/// faz sentido num deles.
fn memory(data: &[u8]) -> Option<u64> {
    let raw = if data.len() >= 8 { u64_at(data, 0) } else { u32_at(data, 0) as u64 };
    let bytes = if raw < 65_536 { raw << 20 } else { raw };
    ((256 << 10)..=(64 << 30)).contains(&bytes).then_some(bytes).filter(|bytes| bytes.is_multiple_of(64 << 10))
}

fn add(out: &mut Vec<Line>, subject: &'static str, name: &str, value: String, detail: String) {
    if !value.trim().is_empty() {
        out.push(line(subject, name, value.trim(), detail));
    }
}

/// Do que o driver anotou: o chip, a memória, o conversor e o BIOS da placa.
fn chip_lines(key: &Key) -> Vec<Line> {
    let mut out = Vec::new();
    if windows().nt {
        let get = |name: &str| noted(key, &format!("HardwareInformation.{name}"));
        add(&mut out, CHIP, "Chip", get("ChipType"), String::new());
        let size_of = |name: &str| key.bytes(&format!("HardwareInformation.{name}")).and_then(|(_, data)| memory(&data));
        add(&mut out, CHIP, "Memória de vídeo dedicada", size_of("qwMemorySize").or_else(|| size_of("MemorySize")).map_or(String::new(), size), tr("a que o driver declara"));
        add(&mut out, CHIP, "Conversor (DAC)", get("DacType"), String::new());
        add(&mut out, CHIP, "Placa", get("AdapterString"), String::new());
        add(&mut out, CHIP, "BIOS de vídeo", get("BiosString"), String::new());
    } else if let Some(info) = key.inside("INFO") {
        let get = |name: &str| info.text(name).unwrap_or_default();
        add(&mut out, CHIP, "Chip", get("ChipType"), Some(get("Revision")).filter(|text| !text.is_empty()).map_or(String::new(), |text| fill("revisão {0}", &[&text])));
        add(&mut out, CHIP, "Memória de vídeo dedicada", info.bytes("VideoMemory").and_then(|(_, data)| memory(&data)).map_or(String::new(), size), tr("a que o driver declara"));
        add(&mut out, CHIP, "Conversor (DAC)", get("DACType"), String::new());
    }
    out
}

fn driver_lines(key: &Key) -> Vec<Line> {
    let mut out = Vec::new();
    let text = |name: &str| key.text(name).unwrap_or_default();
    add(&mut out, DRIVER, "Fornecedor do driver", text("ProviderName"), String::new());
    add(&mut out, DRIVER, "Versão do driver", text("DriverVersion"), String::new());
    add(&mut out, DRIVER, "Data do driver", crate::network::driver_date(&text("DriverDate")), String::new());
    let files: Vec<String> = match key.bytes("InstalledDisplayDrivers") {
        // Uma lista de textos do NT.
        Some((_, data)) if windows().nt => data.split(|b| *b == 0).filter(|part| part.len() > 1).map(from_page).collect(),
        _ => Vec::new(),
    };
    let files = if files.is_empty() { key.inside("DEFAULT").map(|own| ["drv", "vdd", "minivdd"].iter().filter_map(|name| own.text(name)).filter(|name| !name.is_empty()).collect()).unwrap_or(files) } else { files };
    add(&mut out, DRIVER, "Arquivos", files.join(", "), String::new());
    add(&mut out, DRIVER, "Arquivo de instalação (INF)", text("InfPath"), text("InfSection"));
    out
}

fn place_lines(device: &Device) -> Vec<Line> {
    let mut out = Vec::new();
    add(&mut out, PLACE, "Ligada em", device.bus.clone(), device.key().and_then(|key| key.text("LocationInformation")).unwrap_or_default());
    add(&mut out, PLACE, "Identificação", device.id.clone(), fill("revisão {0}", &[&device.revision]));
    for (name, kind) in [("Interrupção", Kind::Irq), ("Portas", Kind::Ports), ("Endereços", Kind::Memory)] {
        add(&mut out, PLACE, name, devices::written(&device.resources, kind).join(", "), String::new());
    }
    if device.problem.unwrap_or(0) != 0 {
        add(&mut out, PLACE, "Problema", tr(devices::problem(device.problem.unwrap_or(0))), fill("código {0}", &[&device.problem.unwrap_or(0).to_string()]));
    }
    out
}

fn cards(all: &[Device], outputs: &[Output]) -> Vec<Sheet> {
    let mut used = Vec::new();
    let mut out: Vec<Sheet> = all
        .iter()
        .filter(|device| device.is(DISPLAY))
        .map(|device| {
            let mut lines = device.class_key().map(|key| [chip_lines(&key), driver_lines(&key)].concat()).unwrap_or_default();
            // No 2000 e no XP, o que o driver anota fica noutra chave: a da saída.
            let model = device.path.rsplit_once('\\').map_or("", |(start, _)| start);
            if let Some(at) = outputs.iter().position(|one| !used.contains(&one.key) && one.id.get(..model.len()).is_some_and(|start| start.eq_ignore_ascii_case(model))) {
                used.push(outputs[at].key.clone());
                if !lines.iter().any(|line| line.0 == CHIP)
                    && let Some(key) = Key::open(HKLM, &outputs[at].key)
                {
                    lines.splice(0..0, chip_lines(&key));
                }
            }
            lines.extend(place_lines(device));
            Sheet { key: format!("card|{}", device.path), name: device.name.clone(), lines }
        })
        .collect();
    if out.is_empty() && windows().nt {
        // O NT 4 não tem a lista de dispositivos: só o mapa dos drivers de vídeo que subiram.
        for (name, path) in Key::open(HKLM, "Hardware\\DeviceMap\\Video").map(|key| key.values()).unwrap_or_default() {
            let Some(key) = Key::open(HKLM, rooted(&path)) else { continue };
            let lines = [chip_lines(&key), driver_lines(&key)].concat();
            // O genérico está sempre na lista, sem dizer nada.
            if lines.is_empty() {
                continue;
            }
            let title = [key.text("Device Description").unwrap_or_default(), noted(&key, "HardwareInformation.AdapterString"), noted(&key, "HardwareInformation.ChipType")].into_iter().find(|text| !text.is_empty());
            out.push(Sheet { key: format!("card|{name}"), name: title.unwrap_or_else(|| name.clone()), lines });
        }
    }
    out
}

// --- As telas --------------------------------------------------------------------------------

/// `DEVMODE`: a largura, a altura, os bits por ponto e os hertz.
fn mode(d: &[u8]) -> Option<[u32; 4]> {
    Some([u32_at(d, 108), u32_at(d, 112), u32_at(d, 104), u32_at(d, 120)]).filter(|m| m[0] >= 320 && m[1] >= 200 && m[2] > 0)
}

fn settings(screen: &str, index: u32) -> Option<[u32; 4]> {
    let mut d = [0u8; 256];
    d[36] = 156;
    let name: Vec<u8> = screen.bytes().chain([0]).collect();
    let name = if screen.is_empty() { core::ptr::null() } else { name.as_ptr() };
    if unsafe { EnumDisplaySettingsA(name, index, d.as_mut_ptr()) } == 0 { None } else { mode(&d) }
}

/// Uma linha por resolução: as cores e as frequências em que ela existe.
fn grouped(mut modes: Vec<[u32; 4]>) -> Vec<Line> {
    modes.sort_unstable();
    let mut out: Vec<Line> = Vec::new();
    for group in modes.chunk_by(|a, b| a[..2] == b[..2]) {
        let list = |at: usize, least: u32| {
            let mut values: Vec<u32> = group.iter().map(|mode| mode[at]).filter(|value| *value > least).collect();
            values.sort_unstable();
            values.dedup();
            values.iter().map(|value| value.to_string()).collect::<Vec<_>>().join(", ")
        };
        // 0 e 1 querem dizer "a de costume".
        let rates = Some(list(3, 1)).filter(|list| !list.is_empty()).map_or(String::new(), |list| format!("{list} Hz"));
        out.push((MODES, format!("{} × {}", group[0][0], group[0][1]), fill("{0} bits por pixel", &[&list(2, 0)]), rates));
    }
    out
}

const MODES: &str = "Modos de vídeo";

fn modes(screen: &str) -> Vec<Line> {
    grouped((0..2000).map_while(|index| settings(screen, index)).collect())
}

/// O arquivo com as cores do monitor, que os programas de imagem usam; do 98 em diante.
fn color_profile(screen: &str, main: bool) -> String {
    let (mut path, mut size) = ([0u8; 260], 260u32);
    let name = z(screen);
    let found = unsafe {
        // No NT e no 98, o nome da tela basta; a principal é a da área de trabalho.
        let dc = if main { GetDC(0) } else { CreateDCA(name.at() as *const u8, core::ptr::null(), 0, 0) };
        let found = dc != 0 && GetICMProfileA(dc, &mut size, path.as_mut_ptr()) != 0;
        if main { ReleaseDC(0, dc) } else { DeleteDC(dc) };
        found
    };
    if found { crate::config::name_of(&from_page(&path)).to_string() } else { String::new() }
}

/// As telas de agora; `hertz`, o que o DirectDraw disse, para quando o Windows não diz.
fn screens(outputs: &[Output], modes: &[Vec<Line>], hertz: u32) -> Vec<Sheet> {
    let names: Vec<(&str, bool)> = outputs.iter().filter(|one| one.flags & 1 != 0).map(|one| (one.screen.as_str(), one.flags & 4 != 0)).collect();
    let names = if names.is_empty() { vec![("", true)] } else { names };
    names
        .iter()
        .enumerate()
        .map(|(i, (screen, main))| {
            let mut lines = Vec::new();
            let now = settings(screen, u32::MAX);
            let (width, height, bits) = now.map_or_else(
                || unsafe {
                    let dc = GetDC(0);
                    let bits = GetDeviceCaps(dc, 12) * GetDeviceCaps(dc, 14);
                    ReleaseDC(0, dc);
                    (GetSystemMetrics(0) as u32, GetSystemMetrics(1) as u32, bits as u32)
                },
                |now| (now[0], now[1], now[2]),
            );
            add(&mut lines, "", "Resolução", format!("{width} × {height}"), fill("{0} bits por pixel", &[&bits.to_string()]));
            let rate = now.map_or(0, |now| now[3]);
            let rate = if rate > 1 { rate } else if *main { hertz } else { 0 };
            add(&mut lines, "", "Taxa de atualização", if rate > 1 { format!("{rate} Hz") } else { tr("este Windows não informa") }, String::new());
            if *main {
                let density = unsafe {
                    let dc = GetDC(0);
                    let density = GetDeviceCaps(dc, 88);
                    ReleaseDC(0, dc);
                    density
                };
                add(&mut lines, "", "Pontos por polegada", density.to_string(), tr("o tamanho das letras do Windows; 96 é o comum"));
            }
            add(&mut lines, "", "Perfil de cor", color_profile(screen, *main), String::new());
            lines.extend(modes.get(i).into_iter().flatten().cloned());
            let number = (i + 1).to_string();
            let name = if names.len() == 1 { tr("Tela") } else { fill(if *main { "Tela {0} (a principal)" } else { "Tela {0}" }, &[&number]) };
            Sheet { key: format!("screen|{i}"), name, lines }
        })
        .collect()
}

// --- Os monitores ----------------------------------------------------------------------------

fn monitor_lines(e: &edid::Edid, page: &[u8]) -> Vec<Line> {
    let mut out = Vec::new();
    let mut put = |name: &str, value: String, detail: String| add(&mut out, "", name, value, detail);
    let none = String::new;
    let maker = edid::maker(&e.maker);
    put("Fabricante do monitor", if maker.is_empty() { e.maker.clone() } else { maker.to_string() }, format!("{}{:04X}", e.maker, e.product));
    put("Modelo", e.name.clone(), none());
    put("Número de série do monitor", e.serial.clone(), none());
    put("Ano de fabricação", e.year.to_string(), if (1..=54).contains(&e.week) { fill("semana {0}", &[&e.week.to_string()]) } else { none() });
    if e.size.0 > 0 {
        let cm = |mm: u32| tenths(mm as u64);
        put("Tamanho da tela", format!("{}\"", tenths(edid::diagonal(e.size) as u64)), format!("{} × {} cm", cm(e.size.0), cm(e.size.1)));
    }
    if let Some((width, height, rate)) = e.native {
        put("Resolução nativa", format!("{width} × {height}"), format!("{} Hz", tenths(rate as u64)));
    }
    if let Some((low, high)) = e.vertical {
        let others = [e.horizontal.map(|(low, high)| format!("{low} – {high} kHz")), (e.clock > 0).then(|| fill("clock de pixel até {0} MHz", &[&e.clock.to_string()]))];
        put("Frequências aceitas", format!("{low} – {high} Hz"), others.into_iter().flatten().collect::<Vec<_>>().join("; "));
    }
    put("Modos de fábrica", edid::established(page).join(", "), none());
    if e.gamma > 0 {
        put("Gama", format!("{}{}{:02}", e.gamma / 100, region(0xE, ","), e.gamma % 100), none());
    }
    let sleeps: Vec<String> = [(4, "espera"), (2, "suspensão"), (1, "desligado")].iter().filter(|(bit, _)| e.sleeps & bit != 0).map(|(_, name)| tr(name)).collect();
    put("Economia de energia (DPMS)", if sleeps.is_empty() { tr("Não") } else { sleeps.join(", ") }, none());
    put("Ficha do monitor (EDID)", e.version.clone(), tr(if e.digital { "entrada digital" } else { "entrada analógica" }));
    out
}

fn monitors(all: &[Device]) -> Vec<Sheet> {
    all.iter()
        .filter(|device| matches!(device.bus.as_str(), "DISPLAY" | "MONITOR"))
        .map(|device| {
            // No 2000 e no XP ela fica numa subchave; no 98 e no Me, também se viu na própria.
            let page = device.key().and_then(|key| key.inside("Device Parameters").and_then(|own| own.bytes("EDID")).or_else(|| key.bytes("EDID"))).map(|(_, data)| data).unwrap_or_default();
            let known = edid::parse(&page);
            let mut lines = known.as_ref().map_or_else(|| vec![line("", "Ficha do monitor (EDID)", tr("o Windows não guardou"), tr("um monitor antigo, ou um cabo sem o fio dela"))], |known| monitor_lines(known, &page));
            add(&mut lines, "", "No Windows", device.name.clone(), device.driver.clone());
            if let Some(key) = device.class_key() {
                add(&mut lines, "", "Resolução máxima do driver", key.text("MaxResolution").unwrap_or_default().replace(',', " × "), String::new());
            }
            let name = known.map(|known| known.name).filter(|name| !name.is_empty()).unwrap_or_else(|| device.name.clone());
            Sheet { key: format!("monitor|{}", device.path), name, lines }
        })
        .collect()
}

// --- OpenGL e DirectX ------------------------------------------------------------------------

/// O que a placa faz sozinha em 2D (`DDCAPS_*`), sem ocupar o processador.
fn draws(caps: u32) -> String {
    let known = [(0, "3D"), (6, "copia"), (9, "estica"), (11, "sobrepõe vídeo"), (22, "cor transparente"), (26, "preenche")];
    known.iter().filter(|(bit, _)| caps & 1 << bit != 0).map(|(_, name)| tr(name)).collect::<Vec<_>>().join(", ")
}

fn api_lines(answers: Option<(&probe::Answers, bool)>) -> Vec<Line> {
    let mut out = Vec::new();
    let mut put = |name: &str, value: String, detail: String| add(&mut out, APIS, name, value, detail);
    let none = String::new;
    let Some((answers, stuck)) = answers else {
        put("Aceleração", tr("perguntando à placa…"), none());
        return out;
    };
    let get = |name: &str| answers.iter().find(|(key, _)| key == name).map_or(String::new(), |(_, value)| value.clone());
    let number = |name: &str| get(name).parse::<u64>().unwrap_or(0);
    let direct = get("ddraw").parse().map(draws).ok();
    put("DirectDraw", tr(match &direct {
        None => "sem resposta",
        Some(list) if list.is_empty() => "sem aceleração: quem desenha é o processador",
        _ => "Aceleração pela placa",
    }), direct.unwrap_or_default());
    if number("ddraw.total") > 0 {
        put("Memória para o DirectDraw", size(number("ddraw.total")), fill("{0} livres", &[&size(number("ddraw.free"))]));
    }
    let version = get("d3d");
    if !version.is_empty() {
        let none_there = !get("d3d.none").is_empty();
        put("Direct3D", version, if none_there { tr("a placa não acelera nada em 3D") } else if get("d3d.geometry") == "1" { tr("a placa calcula também a geometria e a luz") } else { tr("a geometria fica com o processador") });
        put("Pixel shader", get("d3d.pixel"), none());
        put("Vertex shader", get("d3d.vertex"), none());
        put("Maior textura", get("d3d.texture"), none());
        put("Texturas de uma vez", get("d3d.units"), none());
    }
    let kind = match get("gl.kind").as_str() {
        "icd" => tr("Aceleração pela placa"),
        "mcd" => tr("Aceleração parcial, pelo driver do Windows (MCD)"),
        "soft" => tr("sem aceleração: quem desenha é o processador"),
        _ => none(),
    };
    put("Versão do OpenGL", or(get("gl.version"), tr("sem resposta")), kind);
    put("Quem desenha o OpenGL", get("gl.renderer"), get("gl.vendor"));
    if number("gl.extensions") > 0 {
        put("Extensões do OpenGL", get("gl.extensions"), fill("textura de até {0} pontos de lado; profundidade de {1} bits", &[&get("gl.texture"), &get("gl.depth")]));
    }
    if stuck {
        put("Aceleração", tr("o driver não respondeu em 20 segundos"), none());
    }
    out
}

fn or(value: String, other: String) -> String {
    if value.is_empty() { other } else { value }
}

// --- AGP -------------------------------------------------------------------------------------

/// Uma leitura da configuração PCI da placa: a velocidade em uso e a maior que ela aceita.
/// Em cada bit, 1×, 2× e 4×; com o quarto ligado, 4× e 8×.
fn agp(bus: &mut dyn Bus) -> Option<(u32, u32)> {
    for place in (0..3u32).flat_map(|number| (0..32).map(move |slot| number << 8 | slot << 3)) {
        let id = bus.pci(place, 0);
        if matches!(id & 0xFFFF, 0 | 0xFFFF) || bus.pci(place, 8) >> 24 != 3 {
            continue;
        }
        // Tem a lista de capacidades?
        if bus.pci(place, 4) & 0x10_0000 == 0 {
            continue;
        }
        let mut at = bus.pci(place, 0x34) & 0xFC;
        for _ in 0..16 {
            if at < 0x40 {
                break;
            }
            let head = bus.pci(place, at);
            if head & 0xFF == 2 {
                let (status, command) = (bus.pci(place, at + 4), bus.pci(place, at + 8));
                let speed = |bits: u32| (0..3).rev().find(|bit| bits & 1 << bit != 0).map_or(0, |bit| if status & 8 != 0 { 4 << bit } else { 1 << bit });
                // O bit 8 diz que o modo está ligado.
                return Some((if command & 0x100 != 0 { speed(command) } else { 0 }, speed(status)));
            }
            at = head >> 8 & 0xFC;
        }
    }
    None
}

// --- A página --------------------------------------------------------------------------------

/// As de um tipo debaixo de um nó só, quando há mais de uma.
fn place(rows: &mut Vec<Row>, group: &str, sheets: &[Sheet]) {
    let above = (sheets.len() > 1).then_some(group);
    if above.is_some() {
        rows.push(node(group, None, tr(group)));
    }
    for sheet in sheets {
        // Com uma só, o nome do tipo diz o que ela é.
        let name = if above.is_some() || group == SCREENS { sheet.name.clone() } else { format!("{}: {}", tr(single(group)), sheet.name) };
        rows.push(Row { device: above.is_some(), ..node(&sheet.key, above, name) });
        let mut subjects: Vec<&'static str> = Vec::new();
        sheet.lines.iter().filter(|line| !subjects.contains(&line.0)).map(|line| line.0).collect::<Vec<_>>().into_iter().for_each(|subject| if !subjects.contains(&subject) { subjects.push(subject) });
        for subject in subjects {
            let own = sheet.lines.iter().filter(|line| line.0 == subject);
            if subject.is_empty() {
                own.for_each(|line| rows.push(item(&sheet.key, line)));
            } else {
                let key = format!("{}|{subject}", sheet.key);
                rows.push(node(&key, Some(&sheet.key), tr(subject)));
                own.for_each(|line| rows.push(item(&key, line)));
            }
        }
    }
}

const CARDS: &str = "Placas de vídeo";
const SCREENS: &str = "Telas";
const MONITORS: &str = "Monitores";

fn single(group: &str) -> &'static str {
    match group {
        CARDS => "Placa de vídeo",
        _ => "Monitor",
    }
}

impl Gpu {
    /// Na próxima vez, pergunta tudo de novo.
    pub fn forget(&mut self) {
        self.cards = None;
        if matches!(self.probe, probe::Probe::Done { .. }) {
            self.probe = probe::Probe::Idle;
        }
    }

    pub fn rows(&mut self) -> Vec<Row> {
        let outputs = outputs();
        if self.cards.is_none() {
            let all = devices::all();
            self.cards = Some(cards(&all, &outputs));
            self.monitors = monitors(&all);
            let shown: Vec<&str> = outputs.iter().filter(|one| one.flags & 1 != 0).map(|one| one.screen.as_str()).collect();
            self.modes = if shown.is_empty() { vec![modes("")] } else { shown.into_iter().map(modes).collect() };
        }
        let answers = self.probe.poll();
        let hertz = answers.and_then(|(list, _)| list.iter().find(|(key, _)| key == "ddraw.hertz")?.1.parse().ok()).unwrap_or(0);
        let mut rows = Vec::new();
        place(&mut rows, CARDS, self.cards.as_deref().unwrap_or_default());
        if self.cards.as_ref().is_some_and(Vec::is_empty) {
            rows.push(node(CARDS, None, tr(CARDS)));
            rows.push(item(CARDS, &line("", "Placa", tr("este Windows não informa"), "")));
        }
        place(&mut rows, SCREENS, &screens(&outputs, &self.modes, hertz));
        place(&mut rows, MONITORS, &self.monitors);
        // O 95 e o NT 4 quase nunca anotam o monitor.
        if self.monitors.is_empty() {
            rows.push(node(MONITORS, None, tr(MONITORS)));
            rows.push(item(MONITORS, &line("", "Ficha do monitor (EDID)", tr("este Windows não informa"), "")));
        }
        rows.push(node(APIS, None, tr(APIS)));
        let mut lines = api_lines(answers);
        if !windows().nt {
            let found = if self.direct { agp(&mut Ports) } else { None };
            let speed = |rate: u32| format!("{rate}×");
            lines.push(match found {
                Some((now, best)) => line(APIS, "AGP", if now > 0 { speed(now) } else { tr("Desligado") }, fill("a placa aceita até {0}", &[&speed(best)])),
                None if self.direct => line(APIS, "AGP", tr("nenhuma placa AGP respondeu"), ""),
                None => line(APIS, "AGP", "—", tr("só com a opção de ler o chip de sensores da placa-mãe")),
            });
        }
        lines.iter().for_each(|line| rows.push(item(APIS, line)));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memoria_da_placa() {
        assert_eq!(memory(&32u32.to_le_bytes()), Some(32 << 20));
        assert_eq!(memory(&(64u32 << 20).to_le_bytes()), Some(64 << 20));
        assert_eq!(memory(&(6u64 << 30).to_le_bytes()), Some(6 << 30));
        assert!(memory(&[]).is_none() && memory(&123_457u32.to_le_bytes()).is_none());
        assert_eq!(rooted("\\REGISTRY\\Machine\\System\\X"), "System\\X");
        assert_eq!(rooted("System\\X"), "System\\X");
    }

    #[test]
    fn o_que_o_directdraw_faz() {
        assert_eq!(draws(0x0400_0841), ["3D".to_string(), tr("copia"), tr("sobrepõe vídeo"), tr("preenche")].join(", "));
        assert!(draws(0).is_empty());
    }

    #[test]
    fn modos_por_resolucao() {
        let list = grouped(vec![[800, 600, 16, 60], [640, 480, 8, 1], [800, 600, 32, 75], [800, 600, 16, 75]]);
        assert_eq!(list.iter().map(|l| (l.1.as_str(), l.3.as_str())).collect::<Vec<_>>(), [("640 × 480", ""), ("800 × 600", "60, 75 Hz")]);
        assert_eq!(list[1].2, fill("{0} bits por pixel", &["16, 32"]));
        assert!(mode(&[0; 156]).is_none());
    }

    #[test]
    fn o_monitor_em_linhas() {
        let page = edid::tests::page();
        let lines = monitor_lines(&edid::parse(&page).unwrap(), &page);
        let value = |name: &str| lines.iter().find(|l| l.1 == tr(name)).map_or("", |l| &l.2);
        assert_eq!([value("Fabricante do monitor"), value("Resolução nativa"), value("Frequências aceitas")], ["Samsung", "1280 × 1024", "50 – 160 Hz"]);
        assert_eq!(value("Tamanho da tela"), format!("{}\"", tenths(170)));
    }

    #[test]
    fn velocidade_do_agp() {
        struct Fake;
        impl Bus for Fake {
            fn read(&mut self, _: u16) -> u8 {
                0
            }
            fn write(&mut self, _: u16, _: u8) {}
            fn pci(&mut self, place: u32, register: u32) -> u32 {
                match (place, register) {
                    (0x100, 0) => 0x0110_10DE,
                    (0x100, 8) => 0x0300_00B2,
                    (0x100, 4) => 0x02B0_0007,
                    (0x100, 0x34) => 0x60,
                    (0x100, 0x60) => 0x0002_4401,
                    (0x100, 0x44) => 0x0020_0002,
                    (0x100, 0x48) => 0x1F00_0207,
                    (0x100, 0x4C) => 0x1F00_0102,
                    (_, 0) => u32::MAX,
                    _ => 0,
                }
            }
        }
        assert_eq!(agp(&mut Fake), Some((2, 4)));
    }

    #[test]
    fn video_desta_maquina() {
        let mut gpu = Gpu::default();
        for row in gpu.rows() {
            std::println!("{} = {} | {}", row.key, row.cells[1].text, row.cells[2].text);
        }
        // Cada linha se distingue das outras, e toda linha de cima existe.
        let rows = gpu.rows();
        for row in &rows {
            assert_eq!(rows.iter().filter(|other| other.key == row.key).count(), 1, "{}", row.key);
            assert!(row.parent.as_ref().is_none_or(|parent| rows.iter().any(|other| other.key == *parent)));
        }
    }
}
