//! Janelas, controles e menus: o que todas as telas usam.

use alloc::string::String;
use alloc::vec::Vec;

use crate::aw;
use crate::cell::Global;
use crate::text::{Z, tr, tz, z};
use crate::win::*;

pub const TITLE: &str = "Explore your System";

/// Registra uma classe de janela nossa.
pub fn class(name: &str, call: Proc, icon: H, background: H) {
    // Repinta inteira ao mudar de tamanho; a seta de sempre.
    class_with(name, call, icon, background, 3, 32512);
}

pub fn class_with(name: &str, call: Proc, icon: H, background: H, style: u32, cursor: usize) {
    let name = z(name);
    let class = WindowClass {
        size: core::mem::size_of::<WindowClass>() as u32,
        style,
        call,
        class_extra: 0,
        window_extra: 0,
        instance: unsafe { GetModuleHandleA(core::ptr::null()) },
        icon,
        cursor: unsafe { LoadCursorA(0, cursor) },
        background,
        menu: 0,
        name: name.ptr(),
        small_icon: 0,
    };
    aw!(RegisterClassExA / RegisterClassExW(&class));
}

pub fn window(class: &str, title: &str, style: u32, ex: u32, area: Rect, parent: H, id: usize) -> H {
    let (class, title) = (z(class), z(title));
    let instance = unsafe { GetModuleHandleA(core::ptr::null()) };
    aw!(CreateWindowExA / CreateWindowExW(ex, class.ptr(), title.ptr(), style, area.left, area.top, area.width(), area.height(), parent, id, instance, 0))
}

pub fn send(window: H, message: u32, w: usize, l: isize) -> isize {
    aw!(SendMessageA / SendMessageW(window, message, w, l))
}

/// Uma mensagem que tem uma versão para cada formato de texto.
pub fn send_text(window: H, ansi: u32, unicode: u32, w: usize, l: isize) -> isize {
    send(window, if crate::text::wide() { unicode } else { ansi }, w, l)
}

pub fn set_text(window: H, text: &str) {
    let text = z(text);
    aw!(SetWindowTextA / SetWindowTextW(window, text.ptr()));
}

/// Um controle filho, com a letra dada.
pub fn control(class: &str, text: &str, style: u32, area: Rect, parent: H, id: usize, font: H) -> H {
    let edge = if matches!(class, "EDIT" | "SysListView32" | "SysTreeView32" | "LISTBOX") { 0x200 } else { 0 };
    let made = window(class, text, 0x5000_0000 | style, edge, area, parent, id);
    send(made, 0x30, font, 1);
    made
}

pub fn place(window: H, area: Rect) {
    if window != 0 {
        unsafe { MoveWindow(window, area.left, area.top, area.width().max(0), area.height().max(0), 1) };
    }
}

pub fn client(window: H) -> Rect {
    let mut area = Rect::default();
    unsafe { GetClientRect(window, &mut area) };
    area
}

/// A parte da tela que a barra de tarefas não ocupa.
pub fn work_area() -> Rect {
    let mut area = Rect::new(0, 0, 640, 460);
    unsafe { SystemParametersInfoA(48, 0, &mut area as *mut Rect as *mut u8, 0) };
    area
}

/// No meio da tela, e nunca maior que ela.
pub fn centered(width: i32, height: i32) -> Rect {
    let work = work_area();
    let (w, h) = (width.min(work.width()), height.min(work.height()));
    let (x, y) = (work.left + (work.width() - w) / 2, work.top + (work.height() - h) / 2);
    Rect::new(x, y, x + w, y + h)
}

pub struct Menu(pub H);

impl Menu {
    pub fn popup() -> Self {
        Self(unsafe { CreatePopupMenu() })
    }
    pub fn bar() -> Self {
        Self(unsafe { CreateMenu() })
    }
    fn append(&self, flags: u32, id: usize, text: Z) {
        aw!(AppendMenuA / AppendMenuW(self.0, flags, id, text.ptr()));
    }
    pub fn item(&self, id: usize, text: &str) -> &Self {
        self.append(0, id, tz(text));
        self
    }
    /// Um texto que já vem pronto, com `&` como letra comum.
    pub fn literal(&self, id: usize, text: &str, checked: bool) -> &Self {
        self.append(if checked { 8 } else { 0 }, id, z(&text.replace('&', "&&")));
        self
    }
    /// Um texto que já vem pronto, apagado se não se pode escolher.
    pub fn plain(&self, id: usize, text: &str, free: bool) -> &Self {
        self.append(if free { 0 } else { 1 }, id, z(&text.replace('&', "&&")));
        self
    }
    pub fn check(&self, id: usize, text: &str, on: bool) -> &Self {
        self.append(if on { 8 } else { 0 }, id, tz(text));
        self
    }
    pub fn with_key(&self, id: usize, text: &str, key: &str) -> &Self {
        self.append(0, id, z(&alloc::format!("{}\t{key}", tr(text))));
        self
    }
    pub fn line(&self) -> &Self {
        unsafe { AppendMenuA(self.0, 0x800, 0, core::ptr::null()) };
        self
    }
    pub fn sub(&self, text: &str, menu: Menu) -> &Self {
        self.sub_marked(text, menu, false)
    }
    /// Com a marca, se algo dentro dele está escolhido.
    pub fn sub_marked(&self, text: &str, menu: Menu, on: bool) -> &Self {
        self.append(if on { 0x18 } else { 0x10 }, menu.0, tz(text));
        self
    }
    /// O mesmo, com um nome que já vem pronto.
    pub fn sub_literal(&self, text: &str, menu: Menu, on: bool) -> &Self {
        self.append(if on { 0x18 } else { 0x10 }, menu.0, z(&text.replace('&', "&&")));
        self
    }
    /// Mostra no ponteiro e devolve o escolhido, ou 0.
    pub fn ask(self, owner: H) -> usize {
        let mut at = Point::default();
        unsafe { GetCursorPos(&mut at) };
        self.ask_at(owner, at)
    }
    pub fn ask_at(self, owner: H, at: Point) -> usize {
        unsafe {
            // Sem isto o menu da bandeja não fecha quando se clica fora dele.
            SetForegroundWindow(owner);
            let chosen = TrackPopupMenu(self.0, 0x100 | 0x80 | 2, at.x, at.y, 0, owner, 0);
            PostMessageA(owner, 0, 0, 0);
            DestroyMenu(self.0);
            chosen.max(0) as usize
        }
    }
}

/// As caixas abertas, a janela de cada uma e onde estava o teclado nela, a da frente por último. Enquanto
/// uma está aberta, a janela dela não responde.
static DIALOGS: Global<Vec<(H, H, H)>> = Global::new(Vec::new());

/// Mostra uma caixa pronta, com o teclado em `focus`.
pub fn begin_dialog(window: H, owner: H, focus: H) {
    let before = unsafe { GetFocus() };
    DIALOGS.with(|list| list.push((window, owner, before)));
    unsafe {
        if owner != 0 {
            EnableWindow(owner, 0);
        }
        ShowWindow(window, 5);
        SetForegroundWindow(window);
        SetFocus(focus);
    }
}

pub fn end_dialog(window: H) {
    let owner = DIALOGS.with(|list| list.iter().position(|(w, ..)| *w == window).map(|at| list.remove(at)));
    let (_, owner, before) = owner.unwrap_or_default();
    unsafe {
        // Antes de fechar, para o foco voltar à janela de onde ela saiu.
        if owner != 0 {
            EnableWindow(owner, 1);
        }
        DestroyWindow(window);
        // De uma caixa para outra: a de trás continua onde estava.
        if owner != 0 && front_dialog() == owner && GetParent(before) == owner {
            SetFocus(before);
        }
    }
}

/// A caixa que está esperando a pessoa, ou 0.
pub fn front_dialog() -> H {
    DIALOGS.try_with(|list| list.last().map_or(0, |(window, ..)| *window)).unwrap_or(0)
}

fn message_box(owner: H, text: &str, flags: u32) -> i32 {
    let (text, title) = (z(text), z(TITLE));
    aw!(MessageBoxA / MessageBoxW(owner, text.ptr(), title.ptr(), flags))
}

/// Uma frase já traduzida.
pub fn tell(owner: H, text: &str) {
    message_box(owner, text, 0x30);
}

pub fn inform(owner: H, text: &str) {
    message_box(owner, text, 0x40);
}

/// Sim ou não, com "Não" já escolhido.
pub fn confirm(owner: H, text: &str) -> bool {
    message_box(owner, text, 0x4 | 0x30 | 0x100) == 6
}

pub fn copy(owner: H, text: &str) {
    let text = z(text);
    unsafe {
        if OpenClipboard(owner) == 0 {
            return;
        }
        EmptyClipboard();
        let size = text.bytes() as usize + 2;
        let block = GlobalAlloc(0x42, size);
        let to = GlobalLock(block);
        core::ptr::copy_nonoverlapping(text.ptr() as *const u8, to, text.bytes() as usize);
        GlobalUnlock(block);
        SetClipboardData(if crate::text::wide() { 13 } else { 1 }, block);
        CloseClipboard();
    }
}

/// Pede a cor à pessoa.
pub fn pick_color(owner: H, current: u32) -> Option<u32> {
    static mut CUSTOM: [u32; 16] = [0xFFFFFF; 16];
    let mut choice = [36, owner, 0, rgb(current) as usize, &raw mut CUSTOM as usize, 3, 0, 0, 0];
    (unsafe { ChooseColorA(&mut choice) } != 0).then(|| rgb(choice[3] as u32))
}

/// Pede um arquivo que existe. Um atalho é ele mesmo, e não o que ele abre.
pub fn choose_file(owner: H) -> Option<String> {
    let filter = z(&alloc::format!("{}\0*.*\0", tr("Todos os arquivos")));
    let mut buffer = [0u16; 262];
    let mut request = [0usize; 19];
    (request[0], request[1], request[3], request[6]) = (76, owner, filter.at(), 1);
    (request[7], request[8], request[13]) = (buffer.as_mut_ptr() as usize, 260, 0x4 | 0x8 | 0x1000 | 0x8_0000 | 0x10_0000);
    let done = aw!(GetOpenFileNameA / GetOpenFileNameW(&mut request)) != 0;
    // O Windows escreveu em `buffer`, sem que o compilador saiba.
    let buffer: [u16; 262] = unsafe { core::ptr::read_volatile(&buffer) };
    done.then(|| crate::text::unz(&buffer))
}

/// Pede uma pasta ou uma unidade.
pub fn choose_folder(owner: H) -> Option<String> {
    let (title, mut name) = (tz("Escolha a pasta ou a unidade:"), [0u16; 262]);
    // BROWSEINFO: só o que é pasta de verdade.
    let ask = [owner, 0, name.as_mut_ptr() as usize, title.at(), 1, 0, 0, 0];
    let list = aw!(SHBrowseForFolderA / SHBrowseForFolderW(ask.as_ptr()));
    if list == 0 {
        return None;
    }
    let path = crate::text::read(262, |to, _| {
        aw!(SHGetPathFromIDListA / SHGetPathFromIDListW(list, to));
    });
    unsafe { CoTaskMemFree(list) };
    (!path.is_empty()).then_some(path)
}

/// Pede um nome de arquivo para gravar.
pub fn pick_file(owner: H, name: &str) -> Option<String> {
    let filter = z("*.txt\0*.txt\0");
    let extension = z("txt");
    let mut buffer = [0u16; 262];
    let start = z(name);
    let bytes = unsafe { core::slice::from_raw_parts_mut(buffer.as_mut_ptr() as *mut u8, 520) };
    start.copy_to(bytes);
    // OPENFILENAME de 76 bytes, a do Windows 95.
    let mut request = [0usize; 19];
    (request[0], request[1], request[3], request[6]) = (76, owner, filter.at(), 1);
    (request[7], request[8]) = (buffer.as_mut_ptr() as usize, 260);
    (request[13], request[15]) = (0x2 | 0x4 | 0x8 | 0x800, extension.at());
    (aw!(GetSaveFileNameA / GetSaveFileNameW(&mut request)) != 0).then(|| crate::text::unz(&buffer))
}
