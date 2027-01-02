//! A parte da janela que cuida da navegação entre seções (abas ou árvore
//! lateral) e da lista genérica onde as seções de `sections` aparecem.

use windows::Win32::UI::Controls::{
    CDDS_ITEMPOSTPAINT, CDDS_POSTPAINT, CDDS_SUBITEM, CDRF_NOTIFYPOSTPAINT, CDRF_NOTIFYSUBITEMDRAW, CDRF_SKIPDEFAULT, I_IMAGENONE, ILD_TRANSPARENT, ImageList_Draw, LVM_ENSUREVISIBLE, LVM_GETIMAGELIST, LVS_SHAREIMAGELISTS, TVE_EXPAND, TVGN_CARET, TVI_LAST, TVI_ROOT, TVIF_PARAM,
    TVIF_TEXT, TVINSERTSTRUCTW, TVINSERTSTRUCTW_0, TVITEMW, TVM_EXPAND, TVM_INSERTITEMW, TVM_SELECTITEM,
    TVM_SETBKCOLOR, TVM_SETITEMHEIGHT, TVN_ITEMEXPANDEDW, TVN_SELCHANGEDW, TVS_FULLROWSELECT, TVS_HASBUTTONS, TVS_SHOWSELALWAYS,
    WC_TREEVIEWW, HTREEITEM, NMTREEVIEWW,
};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOWTEXT, CreateSolidBrush, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DrawTextW, GetSysColor, SetTextColor,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, MB_ICONERROR, PostMessageW, WM_APP, WM_CLOSE};

use super::*;
use crate::lang::tr;
use crate::sections::{self, Kind, NAVIGATION, SECTIONS, ServiceAction};
use crate::table::Entry;

pub(super) const ID_NAV: usize = 6;
/// Os ramos recolhidos da árvore lateral, pela posição em `sections::BRANCHES`.
const NAV_CLOSED: &str = "nav.collapsed";
pub(super) const ID_TABLE: usize = 7;
/// Mais o número da seção: troca de página (também aceito como mensagem).
pub(super) const CMD_PAGE: usize = 2000;
// Ações do menu de contexto da lista genérica.
const T_FRONT: usize = 2100;
const T_CLOSE: usize = 2101;
const T_GOTO: usize = 2102;
const T_START: usize = 2103;
const T_STOP: usize = 2104;
const T_RESTART: usize = 2105;
const T_EXPLORE: usize = 2106;
const T_PROPERTIES: usize = 2107;
const T_WEB: usize = 2108;
const T_COPY: usize = 2109;
const T_RELOAD: usize = 2110;
const T_ENABLE: usize = 2111;
const T_DISABLE: usize = 2112;
const T_UNINSTALL: usize = 2113;
const T_DISCONNECT: usize = 2114;
const T_LOGOFF: usize = 2115;
const T_MESSAGE: usize = 2118;
const T_CONNECT: usize = 2119;
const T_CLOSE_HANDLE: usize = 2116;
/// Segue a linha: entra, abre ou volta (Navegador WMI, Imagens).
const T_OPEN: usize = 2117;
/// Criar imagem: arquivos, registro ou ambos (nesta ordem).
const T_IMAGE_CREATE: usize = 2120;
const T_IMAGE_CANCEL: usize = 2123;
const T_IMAGE_MARK: usize = 2124;
const T_IMAGE_COMPARE: usize = 2125;
const T_IMAGE_DELETE: usize = 2126;
/// Daqui a `CMD_LATE_LAST`, as ações das tabelas que não couberam nas primeiras.
pub(super) const CMD_LATE: usize = 2210;
pub(super) const CMD_LATE_LAST: usize = 2299;
const T_IMAGE_NOW: usize = 2210;
const T_IMAGE_PRESENT: usize = 2212;
const T_WMI_QUERY: usize = 2211;
/// "Configurar ferramentas…" e, a partir de `T_TOOL`, as ferramentas do usuário.
// Janelas: estado, topo e opacidade.
const T_MINIMIZE: usize = 2127;
const T_MAXIMIZE: usize = 2128;
const T_RESTORE: usize = 2129;
const T_TOPMOST: usize = 2130;
const T_HIDE: usize = 2131;
/// +0 a +3 = 100, 75, 50 e 25 %.
const T_OPACITY: usize = 2132;
const OPACITIES: [u32; 4] = [100, 75, 50, 25];
// Serviços e drivers.
const T_PAUSE: usize = 2136;
const T_CONTINUE: usize = 2137;
/// +0 automático, +1 automático (atrasado), +2 manual, +3 desativado.
const T_START_TYPE: usize = 2138;
const START_TYPES: [(&str, u32, bool); 4] = [("Automático", 2, false), ("Automático (atrasado)", 2, true), ("Manual", 3, false), ("Desativado", 4, false)];
const T_SERVICE_DELETE: usize = 2142;
const T_TCP_CLOSE: usize = 2143;
/// Módulos: finalizar todos os processos que carregam o módulo.
const T_KILL_USERS: usize = 2144;
const T_HISTORY_CLEAR: usize = 2145;
const T_COPY_PATH: usize = 2146;
const T_AUTORUN_RUN: usize = 2147;
const T_AUTORUN_DELETE: usize = 2148;
/// Abrir no Editor do Registro (execuções automáticas e desinstaladores).
const T_REGEDIT: usize = 2190;
const T_UNINSTALL_FOLDER: usize = 2191;
const T_UNINSTALL_MODIFY: usize = 2192;
const T_UNINSTALL_REMOVE: usize = 2193;
/// Usuários: ver ou controlar a sessão de outro usuário (sombra).
const T_SHADOW_VIEW: usize = 2182;
const T_SHADOW_CONTROL: usize = 2183;
/// Usuários: bloquear a própria sessão e abrir as contas de usuário do Windows.
const T_LOCK: usize = 2185;
const T_USER_ACCOUNTS: usize = 2186;
/// Sensores: recomeçar os mínimos e máximos.
const T_SENSORS_RESET: usize = 2187;
/// Sensores: abrir a aba deles na caixa de Opções.
const T_SENSORS_OPTIONS: usize = 2188;
/// Histórico: abrir a aba dele na caixa de Opções.
const T_HISTORY_OPTIONS: usize = 2184;
/// Conexões: medir a demora de cada uma.
const T_DELAY: usize = 2189;
/// Os limites que avisam no sensor selecionado.
const T_SENSOR_LIMITS: usize = 2194;
/// O driver opcional que lê os núcleos e a placa-mãe.
const T_SENSORS_KERNEL: usize = 2195;
/// Mais o lugar (0 ou 1): o sensor vai para o ícone da bandeja.
const T_SENSOR_ICON: usize = 2196;
const T_SENSOR_POPUP: usize = 2198;
/// Medir a pasta de um perfil (Usuários) ou de um programa (Desinstaladores).
const T_PROFILE_SIZE: usize = 2199;
const T_TOOLS: usize = 2149;
const T_TOOL: usize = 2150;
pub(super) const CMD_TABLE_LAST: usize = 2199;
/// As janelas dentro da selecionada (Tarefas e Janelas).
const T_INSIDE: usize = CMD_LATE;
/// Esquece o que foi guardado em "Uso por programa".
const T_USAGE_CLEAR: usize = CMD_LATE + 1;
/// Deixar, ou não, o aparelho da linha acordar o computador (Informações).
const T_WAKER: usize = CMD_LATE + 2;
/// Os externos: a caixa deles e, no botão direito de um, os dois lugares do ícone.
const T_OUTSIDE: usize = CMD_LATE + 3;
/// Mais 0 ou 1: o primeiro ou o segundo lugar do ícone da fonte do sensor.
const T_OUTSIDE_ICON: usize = CMD_LATE + 4;
/// Um ícone de sensores só para o da linha.
const T_SENSOR_NEW_ICON: usize = CMD_LATE + 6;
/// De uma janela: trazê-la para dentro da tela, passá-la para o outro monitor, mostrar onde está.
const T_BRING: usize = CMD_LATE + 7;
const T_NEXT_MONITOR: usize = CMD_LATE + 8;
const T_POINT_OUT: usize = CMD_LATE + 9;
/// Quem está com o arquivo da linha: ver, pedir que feche, finalizar o dela, finalizar todos.
const T_WHO: usize = CMD_LATE + 10;
const T_HOLDER_ASK: usize = CMD_LATE + 11;
const T_HOLDER_END: usize = CMD_LATE + 12;
const T_HOLDERS_END: usize = CMD_LATE + 13;
/// O item no menu do Explorer.
const T_SHELL: usize = CMD_LATE + 14;
/// Execuções automáticas: acrescentar um item, e trocar o da linha por uma tarefa que espera.
const T_AUTORUN_NEW: usize = CMD_LATE + 15;
const T_AUTORUN_DELAY: usize = CMD_LATE + 16;
/// O uso do programa da linha em cada hora, dia e mês.
const T_USAGE_PERIODS: usize = CMD_LATE + 17;
/// Mais duas vezes a posição do ícone acrescentado, mais o lugar.
const T_SENSOR_MORE_ICON: usize = CMD_LATE + 60;
/// Perguntar de quem são os endereços das conexões.
const T_OWNERS: usize = CMD_LATE + 88;
/// As respostas da rede, que em Conexões dão o nome de cada destino.
const T_REPLIES: usize = CMD_LATE + 89;
/// Liga (…+1) ou desliga a árvore lateral; só para testes por mensagem.
/// As ações de processo sobre a linha de outra aba: + (comando − 1000).
pub(super) const CMD_ROW_PROCESS: usize = 2600;
/// No menu dos Módulos, um bloco de mil comandos por processo que o carrega.
const MODULE_PROCESS: usize = 10_000;
/// Dentro do bloco do processo: descarregar o módulo dele.
const MODULE_UNLOAD: usize = 999;

pub(super) const CMD_NAV_TABS: usize = 2200;
/// Mais o número da coluna: ordena a lista genérica por ela.
pub(super) const CMD_SORT: usize = 2300;
/// Mais o índice da coluna: mostra ou esconde a coluna na seção atual.
pub(super) const CMD_COLUMN: usize = 2400;
/// Mais o índice da seção: mostra ou esconde a aba dela.
pub(super) const CMD_TAB: usize = 2500;

/// Uma leitura lenta terminou: lparam = `Box<(u32, sections::Data)>`.
pub(super) const WM_SECTION: u32 = WM_APP + 20;
/// Uma ação lenta terminou: lparam = `Box<String>` (erro; vazio = deu certo).
pub(super) const WM_SECTION_DONE: u32 = WM_APP + 21;

/// Largura da árvore lateral, em pixels: a do português ou, nos idiomas de
/// nomes maiores, o bastante para o mais comprido deles.
pub(super) fn nav_width(dpi: u32) -> i32 {
    let normal = 196 * dpi as i32 / 96;
    if crate::lang::current() == crate::lang::NATIVE {
        return normal;
    }
    let longest = NAVIGATION.into_iter().map(|section| crate::ui::text_width(SECTIONS[section].title, dpi)).max().unwrap_or(0);
    (longest + 36 * dpi as i32 / 96).clamp(normal, normal * 3 / 2)
}

const SECTION_TASKS: usize = 2;
const SECTION_MODULES: usize = 3;
const SECTION_SERVICES: usize = 4;
const SECTION_DRIVERS: usize = 5;
const SECTION_CONNECTIONS: usize = 6;
const SECTION_WINDOWS: usize = 7;
const SECTION_AUTORUNS: usize = 8;
const SECTION_UNINSTALLERS: usize = 9;
const SECTION_USERS: usize = 10;
const SECTION_HISTORY: usize = 12;
const SECTION_FILES: usize = 14;
const SECTION_WMI: usize = 16;
const SECTION_IMAGES: usize = sections::IMAGES;
const SECTION_GPU: usize = sections::GPU;
const SECTION_COMPARISON: usize = sections::COMPARISON;

pub(super) struct Controls {
    pub nav: HWND,
    /// O item da árvore de cada seção (pelo número da seção).
    pub nav_items: Vec<isize>,
    pub title: HWND,
    pub table_list: HWND,
}

pub(super) unsafe fn create(hwnd: HWND, instance: HINSTANCE, font: HFONT, bold: HFONT, icons: HIMAGELIST, dpi: u32) -> Result<Controls> {
    let closed = with_app(|app| saved_numbers(&app.store, NAV_CLOSED)).unwrap_or_default();
    unsafe {
        let child = |class: PCWSTR, style: WINDOW_STYLE, id: usize| {
            CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WS_CHILD | style, 0, 0, 0, 0, Some(hwnd), Some(HMENU(id as *mut c_void)), Some(instance), None)
        };

        // A árvore lateral de seções (a outra forma de navegar, além das abas).
        let nav = child(WC_TREEVIEWW, WS_TABSTOP | WINDOW_STYLE(TVS_HASBUTTONS | TVS_SHOWSELALWAYS | TVS_FULLROWSELECT), ID_NAV)?;
        send(nav, WM_SETFONT, font.0 as usize, 1);
        let _ = SetWindowTheme(nav, w!("Explorer"), PCWSTR::null());
        send(nav, TVM_SETITEMHEIGHT, (24 * dpi / 96) as usize, 0);
        send(nav, TVM_SETBKCOLOR, 0, 0x00F7F5F3);
        let insert = |parent: HTREEITEM, title: &str, param: isize| {
            let mut text = localized(title);
            let item = TVINSERTSTRUCTW {
                hParent: parent,
                hInsertAfter: TVI_LAST,
                Anonymous: TVINSERTSTRUCTW_0 {
                    item: TVITEMW { mask: TVIF_TEXT | TVIF_PARAM, pszText: PWSTR(text.as_mut_ptr()), lParam: LPARAM(param), ..Default::default() },
                },
            };
            send(nav, TVM_INSERTITEMW, 0, &item as *const _ as isize)
        };
        let mut nav_items = vec![0isize; SECTIONS.len()];
        for (branch, (title, inside)) in sections::BRANCHES.iter().enumerate() {
            let parent = insert(TVI_ROOT, title, nav_branch(branch));
            for &section in *inside {
                nav_items[section] = insert(HTREEITEM(parent), SECTIONS[section].title, section as isize);
            }
            if !closed.contains(&(branch as i32)) {
                send(nav, TVM_EXPAND, TVE_EXPAND.0 as usize, parent);
            }
        }

        // O nome da seção, no lugar das abas quando a árvore está em uso.
        let title = child(w!("STATIC"), WINDOW_STYLE(0x80), 8)?; // SS_NOPREFIX
        send(title, WM_SETFONT, bold.0 as usize, 1);

        let table_list = child(
            WC_LISTVIEWW,
            WS_TABSTOP | WS_CLIPCHILDREN | WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS),
            ID_TABLE,
        )?;
        // HEADERDRAGDROP: o usuário arrasta os cabeçalhos para reordenar.
        let ex = LVS_EX_FULLROWSELECT | windows::Win32::UI::Controls::LVS_EX_HEADERDRAGDROP;
        send(table_list, LVM_SETEXTENDEDLISTVIEWSTYLE, ex as usize, ex as isize);
        // A caixa de seleção das Execuções automáticas vem dos dados da linha.
        send(table_list, LVM_SETCALLBACKMASK, LVIS_STATEIMAGEMASK.0 as usize, 0);
        crate::ui::buffer_list(table_list);
        let _ = SetWindowTheme(table_list, w!("Explorer"), PCWSTR::null());
        // Os mesmos ícones da lista de processos (que é a dona da lista de imagens).
        send(table_list, LVM_SETIMAGELIST, LVSIL_SMALL as usize, icons.0 as isize);

        Ok(Controls { nav, nav_items, title, table_list })
    }
}

impl Window {
    /// A lista que a página atual mostra.
    pub(super) fn current_list(&self) -> HWND {
        if is_table(self.view.page) { self.table_list } else { self.list }
    }

    /// Lê (ou pede a leitura de) a seção atual e diz o que mudou na tela.
    pub(super) fn refresh_table(&mut self, m: &Metrics) -> Sync {
        let section = &SECTIONS[self.view.page];
        let mut changed = std::mem::take(&mut self.table.dirty);
        let (now, linger) = (std::time::Instant::now(), std::time::Duration::from_millis(crate::metrics::linger_ms()));
        changed |= self.table.expire(now, linger);
        match section.kind {
            Kind::Live(read, every) => {
                self.table.age += 1;
                if self.table.stale || self.table.age >= every {
                    self.table.stale = false;
                    self.table.age = 0;
                    changed |= self.table.install(read(m), now, linger);
                }
            }
            Kind::Slow(read) if self.table.stale && !self.table.loading => {
                self.table.stale = false;
                self.table.loading = true;
                let (target, generation) = (self.hwnd.0 as isize, self.table.generation);
                let pids: Vec<u32> = m.procs.values().filter(|p| p.ended.is_none()).map(|p| p.pid).collect();
                std::thread::spawn(move || {
                    let result = Box::into_raw(Box::new((generation, read(pids))));
                    // SAFETY: a posse da caixa passa para quem receber a mensagem;
                    // se a janela já não existe, ela é liberada aqui mesmo.
                    unsafe {
                        if PostMessageW(Some(HWND(target as *mut c_void)), WM_SECTION, WPARAM(0), LPARAM(result as isize)).is_err() {
                            drop(Box::from_raw(result));
                        }
                    }
                });
            }
            Kind::Network => {
                self.table.stale = false;
                changed |= self.table.install(crate::network::section(m, &self.perf.net), now, linger);
            }
            _ => {}
        }
        // A assinatura de cada arquivo chega aos poucos, e só se alguém a quer ver.
        if let Some(signed) = sections::SIGNED.iter().find(|signed| signed.section == self.view.page)
            && (self.table_cols.contains(&signed.verdict) || self.table_cols.contains(&signed.signer))
        {
            changed |= self.table.sign(signed);
        }
        // O tempo, a CPU e a memória do processo de cada serviço andam; o resto da lista, não.
        if self.view.page == SECTION_SERVICES && crate::services::FOLLOWED.iter().any(|column| self.table_cols.contains(column)) {
            changed |= crate::services::follow(&mut self.table.data.rows, m);
        }
        // Nos drivers, o tempo em interrupções (só com as colunas à mostra) e quem usa cada etiqueta.
        if self.view.page == SECTION_DRIVERS {
            changed |= crate::devices::follow(&mut self.table.data.rows, crate::devices::FOLLOWED.iter().any(|column| self.table_cols.contains(column)));
        }
        // O tamanho que alguém mandou medir chega depois da lista.
        if self.view.page == SECTION_UNINSTALLERS {
            changed |= crate::programs::fill_sizes(&mut self.table.data.rows);
        }
        let mut chips = None;
        if changed {
            // Os filtros rápidos: os botões saem dos dados, e as escolhas tiram linhas.
            let chosen = self.table.choices.get(&self.view.page).cloned().unwrap_or_default();
            let (views, keep) = crate::filters::compute(crate::filters::facets(self.view.page), &chosen, &self.table.data);
            if views != self.table.facets || self.table.facets_stale {
                self.table.facets_stale = false;
                self.table.facets = views;
                chips = Some(self.table.facets.clone());
            }
            self.table.visible.clone_from(&self.table_cols);
            self.table.rebuild(section.columns, &keep);
        }
        // Na Rede, antes dos filtros da lista vêm os seletores dos gráficos.
        let mut relayout = false;
        if self.view.page == sections::NETWORK {
            let adapters = &m.net.adapters;
            // O que a caixa de filtro deixa na lista fica também nos gráficos.
            if changed || self.perf.net.matching.is_some() == self.table.filter.is_empty() {
                self.perf.net.matching = (!self.table.filter.is_empty()).then(|| self.table.passing().filter_map(|row| crate::network::card_of(&row.key)).collect::<std::collections::BTreeSet<_>>().into_iter().collect());
            }
            self.perf.net_names = self.perf.net.names(adapters);
            let views = self.perf.net.views(adapters, &self.perf.layout);
            if views != self.graph_facets || chips.is_some() || self.process_facets_stale {
                self.process_facets_stale = false;
                self.graph_facets = views;
                chips = Some(self.graph_facets.iter().chain(&self.table.facets).cloned().collect());
            }
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(self.perf.hwnd, &mut client) };
            let width = client.right as f32 * 96.0 / self.dpi.max(96) as f32;
            relayout = self.perf.net.height(width, adapters) != self.pane;
        }

        let index = self.table.index_of_selected();
        if index.is_none() {
            self.table.selected = None;
        }
        let select = (index != self.table.selected_index).then_some(index);
        self.table.selected_index = index;

        let (shown, total) = (self.table.shown(), self.table.data.rows.len());
        let mut status = format!("  {}: {}", section.title, thousands(shown as u64));
        if shown != total {
            status += &format!(" de {}", thousands(total as u64));
        }
        // Traduzido parte a parte: a nota tem frases com ";" e ":" dentro do parêntese.
        status = tr(&status).into_owned();
        if self.table.loading {
            status += &format!("  ({})", tr("carregando…"));
        }
        if !self.table.data.note.is_empty() {
            status += &format!("  ({})", tr(&format!("lista parcial: {}", self.table.data.note)));
        }
        status += "  ";
        status += &tr(&super::statusbar::line(m));
        Sync {
            list: self.table_list,
            status: self.status,
            repaint: (self.view.page == sections::NETWORK).then_some(self.perf.hwnd),
            count: self.table.order.len(),
            select,
            changed: Vec::new(),
            // Vazia, a lista diz por quê; carregando, há quanto tempo.
            invalidate: changed || self.table.waiting(),
            status_text: crate::ui::wide(&status),
            chips,
            relayout,
        }
    }

    /// O título (com a contagem) se a linha da tela for um nó da árvore.
    fn node_title(&self, index: usize) -> Option<String> {
        self.table.node(index).map(|node| format!("{} ({})", if node.raw { node.title.as_str().into() } else { crate::lang::tr(&node.title) }, node.count))
    }

    /// A caixa de seleção de uma linha de Execuções automáticas: marcada se o
    /// item está ativo. `None` onde não há caixa (outras seções, e os itens
    /// de RunOnce, que não têm como ser desligados). É o mesmo dado que o
    /// menu do botão direito usa: os dois andam juntos.
    fn autorun_check(&self, i: usize) -> Option<bool> {
        if self.table.section != SECTION_AUTORUNS {
            return None;
        }
        let row = self.table.data.rows.get(i)?;
        crate::autoruns::state(&row.key, &row.cells)
    }

    /// A célula vazia de "Seu limite" ou de "No popup" de um sensor que está
    /// medindo: mostra o que um clique nela faz.
    fn invitation(&self, index: usize, column: usize) -> Option<&'static str> {
        let command = self.cell_command(index, column).filter(|_| !self.table.is_part(index))?;
        let empty = self.table.row(index)?.cells.get(*self.table_cols.get(column)?)?.is_empty();
        empty.then_some(if command == T_SENSOR_LIMITS { "definir…" } else { "mostrar" })
    }

    /// O que faz um clique na célula da tela, se ela é de uma escolha do sensor.
    fn cell_command(&self, index: usize, column: usize) -> Option<usize> {
        if self.table.section != sections::SENSORS {
            return None;
        }
        let command = match *self.table_cols.get(column)? {
            crate::sensors::CELL_LIMIT => T_SENSOR_LIMITS,
            crate::sensors::CELL_POPUP => T_SENSOR_POPUP,
            _ => return None,
        };
        self.table.row(index).filter(|row| crate::sensors::measures(&row.cells)).map(|_| command)
    }

    fn display_table(&mut self, item: &mut LVITEMW) {
        let (index, column) = (item.iItem.max(0) as usize, item.iSubItem.max(0) as usize);
        match self.table.order.get(index).copied() {
            Some(Entry::Node(_)) => {
                if item.mask.0 & LVIF_STATE.0 != 0 {
                    item.state = LIST_VIEW_ITEM_STATE_FLAGS(0);
                    item.stateMask = LVIS_STATEIMAGEMASK;
                }
                if item.mask.0 & LVIF_TEXT.0 != 0 {
                    // O desenho é feito à mão; este texto é para leitores de tela.
                    let text = if column == 0 { self.node_title(index).unwrap_or_default() } else { String::new() };
                    copy_text(item, &text);
                }
                if item.mask.0 & LVIF_IMAGE.0 != 0 {
                    item.iImage = I_IMAGENONE;
                }
            }
            Some(Entry::Item(i)) => {
                if item.mask.0 & LVIF_TEXT.0 != 0 {
                    // A coluna da tela pode não ser a mesma dos dados (há colunas escondidas).
                    let data_column = self.table_cols.get(column).copied().unwrap_or(column);
                    let cell = self.invitation(index, column).unwrap_or_else(|| self.table.data.rows[i].cells.get(data_column).map_or("", String::as_str));
                    // Abertos embaixo, os itens não se repetem aqui: fica a conta deles.
                    let summary = self.table.summary(i, data_column);
                    let text = match &summary {
                        Some(summary) => tr(summary),
                        None => SECTIONS[self.table.section].columns.get(data_column).map_or(cell.into(), |c| c.show(cell)),
                    };
                    // Em lista corrida o grupo vai junto do nome, que sozinho
                    // ("Núcleo 1") não diz de quem é.
                    if column == 0 && self.table.grouped() && !self.table.in_tree() {
                        // A placa e o disco já dizem o que são.
                        let path = self.table.data.path(self.table.data.rows[i].group);
                        let known = path.len() > 1 && crate::sensors::GATHERED.contains(&path[0]);
                        let path: Vec<_> = path[usize::from(known)..].iter().map(|step| crate::lang::tr(step)).collect();
                        copy_text(item, &format!("{text}  ({})", path.join(" — ")));
                    } else {
                        copy_text(item, &text);
                    }
                }
                if item.mask.0 & LVIF_STATE.0 != 0 {
                    // Imagem de estado nos bits 12–15: 0 = sem caixa, 1 = desmarcada, 2 = marcada.
                    let image = match self.autorun_check(i) {
                        Some(true) => 2,
                        Some(false) => 1,
                        None => 0,
                    };
                    item.state = LIST_VIEW_ITEM_STATE_FLAGS(image << 12);
                    item.stateMask = LVIS_STATEIMAGEMASK;
                }
                // Um nível a mais que o nó de cima, que ainda leva a seta.
                if column == 0 && item.mask.0 & LVIF_INDENT.0 != 0 {
                    item.iIndent = self.table.indent(i) as i32;
                }
                if column == 0 && item.mask.0 & LVIF_IMAGE.0 != 0 {
                    item.iImage = match self.table.icons.get(i).copied().flatten() {
                        Some(icon) => icon,
                        None => {
                            let path = self.table.data.rows[i].icon.clone();
                            let icon = if path.is_empty() { I_IMAGENONE } else { self.icon_for(&path) };
                            if let Some(slot) = self.table.icons.get_mut(i) {
                                *slot = Some(icon);
                            }
                            icon
                        }
                    };
                }
            }
            // Um dos itens de uma célula com vários, com um tracinho.
            Some(Entry::Part(i, part)) => {
                if item.mask.0 & LVIF_TEXT.0 != 0 {
                    let data_column = self.table_cols.get(column).copied().unwrap_or(column);
                    copy_text(item, &self.table.part_text(i, part, data_column));
                }
                if item.mask.0 & LVIF_STATE.0 != 0 {
                    item.state = LIST_VIEW_ITEM_STATE_FLAGS(0);
                    item.stateMask = LVIS_STATEIMAGEMASK;
                }
                if column == 0 && item.mask.0 & LVIF_INDENT.0 != 0 {
                    item.iIndent = self.table.indent(i) as i32 + 1;
                }
                if item.mask.0 & LVIF_IMAGE.0 != 0 {
                    item.iImage = I_IMAGENONE;
                }
            }
            None => {}
        }
    }

    fn table_selection(&mut self, n: &NMLISTVIEW) {
        let selected = |state: u32| state & LVIS_SELECTED.0 != 0;
        match (selected(n.uOldState), selected(n.uNewState)) {
            (false, true) => {
                self.table.selected = self.table.key_at(n.iItem as usize);
                self.table.selected_index = self.table.selected.is_some().then_some(n.iItem as usize);
            }
            (true, false) if !self.syncing => {
                if n.iItem < 0 || self.table.selected_index == Some(n.iItem as usize) {
                    self.table.selected = None;
                    self.table.selected_index = None;
                }
            }
            _ => {}
        }
    }
}

/// A linha selecionada na lista genérica, copiada para agir fora do empréstimo.
struct Selected {
    section: usize,
    key: String,
    cells: Vec<String>,
    file: String,
}

fn selected() -> Option<Selected> {
    with_app(|app| {
        let window = app.window.as_ref()?;
        let index = window.table.selected_index?;
        // Sobre o que já terminou não há o que fazer.
        if window.table.mark(index) == Some(crate::table::Mark::Ended) {
            return None;
        }
        let row = window.table.row(index)?;
        Some(Selected { section: window.table.section, key: row.key.clone(), cells: row.cells.clone(), file: row.icon.clone() })
    })
    .flatten()
}

/// Uma lista de números gravada como "1,2,3".
fn saved_numbers(store: &crate::settings::Store, key: &str) -> Vec<i32> {
    store.get(key).map_or(Vec::new(), |list| list.split(',').filter(|part| !part.is_empty()).map(|part| part.trim().parse().unwrap_or(0)).collect())
}

/// Guarda (em DIPs) as larguras que o usuário deu às colunas da seção atual.
pub(super) fn capture_table_widths() {
    let Some(Some((list, page, dpi))) = with_app(|app| app.window.as_ref().map(|w| (w.table_list, w.view.page, w.dpi))) else {
        return;
    };
    if !is_table(page) || SECTIONS[page].columns.is_empty() {
        return;
    }
    let Some((shown, mut widths)) = with_app(|app| {
        let shown = app.window.as_ref().map_or(Vec::new(), |w| w.table_cols.clone());
        (shown, saved_numbers(&app.store, &format!("table.{page}.widths")))
    }) else {
        return;
    };
    // As colunas escondidas ficam com a largura que tinham.
    widths.resize(SECTIONS[page].columns.len(), 0);
    // A ordem em que o usuário arrastou as colunas (números das colunas da seção).
    let mut order = vec![0i32; shown.len()];
    if !shown.is_empty() && unsafe { send(list, windows::Win32::UI::Controls::LVM_GETCOLUMNORDERARRAY, order.len(), order.as_mut_ptr() as isize) } != 0 {
        let text: Vec<String> = order.iter().filter_map(|&position| shown.get(position as usize)).map(usize::to_string).collect();
        with_app(|app| app.store.set(&format!("table.{page}.order"), text.join(",")));
    }
    let mut measured = false;
    for (position, column) in shown.into_iter().enumerate() {
        let width = unsafe { send(list, LVM_GETCOLUMNWIDTH, position, 0) } as i32 * 96 / dpi.max(1) as i32;
        // Antes da primeira leitura as colunas ainda nem existem.
        if width > 0 && column < widths.len() {
            widths[column] = width;
            measured = true;
        }
    }
    if measured {
        let text: Vec<String> = widths.iter().map(i32::to_string).collect();
        with_app(|app| app.store.set(&format!("table.{page}.widths"), text.join(",")));
    }
}

/// Os Sensores ganharam colunas no meio ("Seu limite" e "No popup"): o que estava
/// gravado das de depois anda uma casa, e nada do que a pessoa arrumou se perde.
pub fn migrate_columns(store: &mut crate::settings::Store) {
    // Quantas colunas havia antes de cada uma chegar, e onde ela entrou.
    for (before, new) in [(10, 7), (11, crate::sensors::CELL_POPUP)] {
        add_column(store, sections::SENSORS, before, new as i32);
    }
    for layout in &sections::LAYOUTS {
        adopt_columns(store, layout);
    }
}

/// As colunas que chegaram ao fim de uma seção desde a última vez (todas, na
/// primeira): cada uma vai para o seu lugar, ou nasce escondida, e o que a pessoa
/// já tinha arrumado fica como estava.
fn adopt_columns(store: &mut crate::settings::Store, layout: &sections::Layout) {
    let key = |what: &str| format!("table.{}.{what}", layout.section);
    let count = SECTIONS[layout.section].columns.len();
    let mut widths = saved_numbers(store, &key("widths"));
    let known = widths.len();
    if known >= count {
        return;
    }
    widths.resize(count, 0);
    let mut order: Vec<i32> = saved_numbers(store, &key("order"));
    if order.is_empty() {
        order = (0..known as i32).collect();
    }
    for column in known..count {
        // Ao lado da que combina com ela, onde quer que a pessoa a tenha posto.
        let beside = layout.beside.iter().find(|(new, _)| *new == column).and_then(|(_, old)| order.iter().position(|shown| *shown == *old as i32));
        order.insert(beside.map_or(order.len(), |at| at + 1), column as i32);
    }
    let mut hidden: Vec<i32> = saved_numbers(store, &key("hidden"));
    hidden.extend(layout.hidden.iter().filter(|column| **column >= known).map(|column| *column as i32));
    hidden.sort_unstable();
    hidden.dedup();
    for (what, list) in [("widths", widths), ("order", order), ("hidden", hidden)] {
        store.set(&key(what), list.iter().map(i32::to_string).collect::<Vec<_>>().join(","));
    }
}

#[cfg(test)]
#[test]
fn colunas_que_chegam_ao_fim() {
    let layout = sections::Layout { section: 2, beside: &[(3, 0)], hidden: &[2] };
    let count = SECTIONS[2].columns.len();
    let mut store = crate::settings::Store::default();
    let read = |store: &crate::settings::Store, what: &str| saved_numbers(store, &format!("table.2.{what}"));
    // Nada gravado: a de lugar marcado entra ao lado da sua, e a outra nasce escondida.
    adopt_columns(&mut store, &layout);
    assert_eq!(read(&store, "order")[..4], [0, 3, 1, 2]);
    assert_eq!((read(&store, "hidden"), read(&store, "widths").len()), (vec![2], count));
    // Mostrada pela pessoa, continua à mostra.
    store.set("table.2.hidden", "");
    adopt_columns(&mut store, &layout);
    assert!(read(&store, "hidden").is_empty());
    // De quem já tinha arrumado as três primeiras, nada muda de lugar.
    for (what, value) in [("widths", "7,8,9"), ("order", "2,0,1"), ("hidden", "1")] {
        store.set(&format!("table.2.{what}"), value);
    }
    adopt_columns(&mut store, &layout);
    assert_eq!((read(&store, "order")[..4].to_vec(), read(&store, "hidden")), (vec![2, 0, 3, 1], vec![1]));
    assert_eq!(read(&store, "widths")[..4], [7, 8, 9, 0]);
    for layout in &sections::LAYOUTS {
        let columns = SECTIONS[layout.section].columns.len();
        assert!(layout.beside.iter().all(|(new, old)| *new < columns && old < new), "{}", SECTIONS[layout.section].title);
        assert!(layout.hidden.iter().all(|column| *column > 0 && *column < columns));
    }
}

fn add_column(store: &mut crate::settings::Store, section: usize, before: usize, new: i32) {
    let key = |what: &str| format!("table.{section}.{what}");
    let mut widths = saved_numbers(store, &key("widths"));
    if widths.len() != before {
        return;
    }
    let write = |list: &[i32]| list.iter().map(i32::to_string).collect::<Vec<_>>().join(",");
    let moved = |column: i32| if column >= new { column + 1 } else { column };
    widths.insert(new as usize, 0);
    store.set(&key("widths"), write(&widths));
    let mut order: Vec<i32> = saved_numbers(store, &key("order")).into_iter().map(moved).collect();
    if !order.is_empty() {
        // Ao lado da que a precede, onde quer que ela esteja.
        let place = order.iter().position(|column| *column == new - 1).map_or(order.len(), |at| at + 1);
        order.insert(place, new);
        store.set(&key("order"), write(&order));
    }
    let hidden: Vec<i32> = saved_numbers(store, &key("hidden")).into_iter().map(moved).collect();
    store.set(&key("hidden"), write(&hidden));
    let sort = store.get(&key("sort")).and_then(|sort| sort.split_once(':')).and_then(|(column, way)| Some(format!("{}:{way}", moved(column.parse().ok()?))));
    if let Some(sort) = sort {
        store.set(&key("sort"), sort);
    }
}

#[cfg(test)]
#[test]
fn as_colunas_novas_dos_sensores() {
    assert_eq!(SECTIONS[sections::SENSORS].columns.len(), 12);
    let mut store = crate::settings::Store::default();
    let key = |what: &str| format!("table.{}.{what}", sections::SENSORS);
    for (what, value) in [("widths", "1,2,3,4,5,6,7,8,9,10"), ("order", "0,6,1,8"), ("hidden", "5,9"), ("sort", "8:asc")] {
        store.set(&key(what), value);
    }
    for _ in 0..2 {
        // A segunda vez não muda mais nada.
        migrate_columns(&mut store);
        let now = ["widths", "order", "hidden", "sort"].map(|what| store.get(&key(what)).unwrap_or("").to_string());
        assert_eq!(now, ["1,2,3,4,5,6,0,7,0,8,9,10", "0,7,8,1,10,6", "5,11", "10:asc"]);
    }
}

/// Recria as colunas da lista genérica para a seção atual.
fn table_columns() {
    let Some(Some((list, page, dpi, saved, shown, wanted))) = with_app(|app| {
        let page = app.window.as_ref()?.view.page;
        let saved = saved_numbers(&app.store, &format!("table.{page}.widths"));
        let wanted = saved_numbers(&app.store, &format!("table.{page}.order"));
        // A seção ganhou ou perdeu colunas desde que isto foi gravado: as
        // posições já não dizem de que coluna se fala.
        let stale = !saved.is_empty() && saved.len() != SECTIONS[page].columns.len();
        let (saved, wanted) = if stale { Default::default() } else { (saved, wanted) };
        // As colunas que o usuário escondeu (a primeira fica sempre: leva o ícone).
        let hidden = saved_numbers(&app.store, &format!("table.{page}.hidden"));
        let shown: Vec<usize> = (0..SECTIONS[page].columns.len()).filter(|&c| c == 0 || !hidden.contains(&(c as i32))).collect();
        let w = app.window.as_mut()?;
        w.table_cols = shown.clone();
        Some((w.table_list, page, w.dpi, saved, shown, wanted))
    }) else {
        return;
    };
    unsafe {
        send(list, LVM_SETITEMCOUNT, 0, 0);
        // As caixas de seleção existem só nas Execuções automáticas.
        let boxes = windows::Win32::UI::Controls::LVS_EX_CHECKBOXES;
        send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, boxes as usize, if page == SECTION_AUTORUNS { boxes as isize } else { 0 });
        if page != SECTION_AUTORUNS {
            // Sem a lista de imagens de estado não sobra o espaço da caixa.
            let old = send(list, LVM_SETIMAGELIST, LVSIL_STATE as usize, 0);
            if old != 0 {
                let _ = windows::Win32::UI::Controls::ImageList_Destroy(Some(HIMAGELIST(old)));
            }
        }
        while send(list, LVM_DELETECOLUMN, 0, 0) != 0 {}
        // A ordem gravada, traduzida para as posições das colunas mostradas agora.
        let mut order: Vec<i32> = (0..shown.len() as i32).collect();
        order.sort_by_key(|&i| wanted.iter().position(|column| *column == shown[i as usize] as i32).unwrap_or(usize::MAX));
        for (i, data_column) in shown.into_iter().enumerate() {
            let c = &SECTIONS[page].columns[data_column];
            let saved = saved.get(data_column).copied().filter(|w| *w > 0);
            let (width, chosen) = (saved.unwrap_or(c.width), saved.is_some());
            let mut text = localized(c.title);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                // A primeira coluna de uma ListView é sempre alinhada à esquerda.
                fmt: if c.right && i > 0 { LVCFMT_RIGHT } else { LVCFMT_LEFT },
                cx: if chosen { width * dpi as i32 / 96 } else { crate::ui::column_width(c.title, width, dpi) },
                pszText: PWSTR(text.as_mut_ptr()),
                ..Default::default()
            };
            send(list, LVM_INSERTCOLUMNW, i, &column as *const _ as isize);
        }
        if !wanted.is_empty() {
            send(list, windows::Win32::UI::Controls::LVM_SETCOLUMNORDERARRAY, order.len(), order.as_ptr() as isize);
        }
    }
    sort_arrow();
}

fn sort_arrow() {
    let Some(Some((list, shown, sort))) = with_app(|app| app.window.as_ref().map(|w| (w.table_list, w.table_cols.clone(), w.table.sort()))) else {
        return;
    };
    crate::ui::sort_arrow(list, shown, sort);
}

thread_local! {
    /// As seções que aparecem como abas, na ordem das abas.
    static SHOWN_TABS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn shown_tabs() -> Vec<usize> {
    SHOWN_TABS.with_borrow(|tabs| tabs.clone())
}

/// Refaz a faixa de abas com as seções que o usuário quer ver (`tabs.hidden`
/// guarda as escondidas). A árvore lateral mostra sempre todas.
pub(super) fn build_tabs() {
    let Some(Some((tabs, hidden))) = with_app(|app| {
        let hidden = saved_numbers(&app.store, "tabs.hidden");
        app.window.as_ref().map(|w| (w.tabs, hidden))
    }) else {
        return;
    };
    let mut shown: Vec<usize> = NAVIGATION.into_iter().filter(|section| !hidden.contains(&(*section as i32))).collect();
    if shown.is_empty() {
        shown.push(sections::PROCESSES);
    }
    unsafe {
        send(tabs, 0x1309, 0, 0); // TCM_DELETEALLITEMS
        for (i, section) in shown.iter().enumerate() {
            let mut text = localized(SECTIONS[*section].title);
            let item = TCITEMW { mask: TCIF_TEXT, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
            send(tabs, TCM_INSERTITEMW, i, &item as *const _ as isize);
        }
    }
    SHOWN_TABS.set(shown);
}

/// Mostra ou esconde a aba de uma seção, e grava a escolha.
pub(super) fn toggle_tab(section: usize) {
    if !NAVIGATION.contains(&section) {
        return;
    }
    let page = with_app(|app| {
        let mut hidden = saved_numbers(&app.store, "tabs.hidden");
        match hidden.iter().position(|s| *s == section as i32) {
            Some(position) => {
                hidden.remove(position);
            }
            // A última aba não sai.
            None if hidden.len() + 1 < NAVIGATION.len() => hidden.push(section as i32),
            None => {}
        }
        hidden.sort_unstable();
        let text: Vec<String> = hidden.iter().map(i32::to_string).collect();
        app.store.set("tabs.hidden", text.join(","));
        app.store.save();
        app.window.as_ref().map(|w| (w.view.page, w.view.nav_tree))
    })
    .flatten();
    build_tabs();
    let shown = shown_tabs();
    match page {
        // Nas abas, a seção escondida não teria como ser alcançada: vai para a primeira.
        Some((page, false)) if !shown.contains(&page) && page != sections::COMPARISON => set_page(shown.first().copied().unwrap_or(0)),
        _ => mark_navigation(),
    }
}

/// As seções que podem virar aba, com o título e se aparecem (caixa de Opções).
pub fn tab_choices() -> Vec<(usize, &'static str, bool)> {
    let hidden = with_app(|app| saved_numbers(&app.store, "tabs.hidden")).unwrap_or_default();
    sections::BRANCHES.iter().flat_map(|(_, inside)| *inside).map(|&section| (section, SECTIONS[section].title, !hidden.contains(&(section as i32)))).collect()
}

/// Deixa à mostra só as abas de `shown` (caixa de Opções).
pub fn set_tabs(shown: &[usize]) {
    // Primeiro as que aparecem: a última à mostra nunca sai.
    for showing in [true, false] {
        for (section, _, on) in tab_choices() {
            if on != showing && shown.contains(&section) == showing {
                toggle_tab(section);
            }
        }
    }
}

/// As abas para ligar e desligar, nos mesmos ramos da árvore lateral.
pub(super) fn append_tabs(menu: HMENU, shown: &[usize]) {
    for (title, inside) in sections::BRANCHES {
        crate::branch::submenu(menu, title, false, |sub| {
            for section in inside {
                crate::branch::check(sub, CMD_TAB + section, SECTIONS[*section].title, shown.contains(section));
            }
        });
    }
}

/// O menu de escolha das abas (botão direito na faixa de abas).
pub(super) fn tabs_menu(hwnd: HWND, at: POINT) {
    let shown = shown_tabs();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        append_tabs(menu, &shown);
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        if command >= CMD_TAB {
            toggle_tab(command - CMD_TAB);
        }
    }
}

/// Marca a seção atual nas abas e na árvore e escreve o título.
fn mark_navigation() {
    let Some(Some((tabs, nav, title, item, page))) = with_app(|app| {
        app.window.as_ref().map(|w| (w.tabs, w.nav, w.title, w.nav_items.get(w.view.page).copied().unwrap_or(0), w.view.page))
    }) else {
        return;
    };
    unsafe {
        // A comparação não tem aba: fica na das imagens. Seção sem aba: nenhuma marcada.
        let section = if page == sections::COMPARISON { sections::IMAGES } else { page };
        let tab = SHOWN_TABS.with_borrow(|tabs| tabs.iter().position(|s| *s == section));
        send(tabs, TCM_SETCURSEL, tab.unwrap_or(usize::MAX), 0);
        // Uma página sem item na árvore (a comparação de imagens) deixa a seleção onde está.
        if item != 0 {
            send(nav, TVM_SELECTITEM, TVGN_CARET as usize, item); // avisa com TVN_SELCHANGED, que não acha nada a mudar
        }
        let _ = SetWindowTextW(title, PCWSTR(localized(SECTIONS[page].title).as_ptr()));
    }
}

/// Deixa a navegação e a lista genérica de acordo com a página gravada.
pub(super) fn prepare() {
    with_app(|app| {
        app.window.as_mut().map(|w| {
            let page = w.view.page;
            w.table.reset(page);
        })
    });
    build_tabs();
    table_columns();
    mark_navigation();
}

/// Troca de seção.
pub(super) fn set_page(page: usize) {
    if page >= SECTIONS.len() {
        return;
    }
    capture_widths();
    let Some(Some((hwnd, edit))) = with_app(|app| {
        let w = app.window.as_mut()?;
        if w.view.page == page {
            return None;
        }
        w.view.page = page;
        w.filter.clear();
        w.table.reset(page);
        w.process_facets_stale = true;
        Some((w.hwnd, w.filter_edit))
    }) else {
        return;
    };
    unsafe {
        let _ = SetWindowTextW(edit, w!("")); // o filtro é de cada seção
    }
    super::chips::set(Vec::new()); // os botões são de cada seção
    table_columns();
    mark_navigation();
    show_page();
    layout(hwnd);
    refresh_now();
}

/// Clique num botão dos filtros rápidos (`view`: a faceta na faixa).
pub(super) fn on_chip(view: usize, chip: usize) {
    use super::chips;
    if view == chips::TOGGLE {
        // Recolher ou exibir: as escolhas continuam valendo.
        let collapsed = !chips::collapsed();
        let hwnd = with_app(|app| {
            app.set_option(chips::COLLAPSED_KEY, collapsed);
            app.window.as_ref().map(|w| w.hwnd)
        });
        if chips::set_collapsed(collapsed)
            && let Some(Some(hwnd)) = hwnd
        {
            layout(hwnd);
        }
        return;
    }
    if view == chips::CLEAR {
        let changed = with_app(|app| {
            let w = app.window.as_mut()?;
            let section = w.view.page;
            let network = section == sections::NETWORK;
            if network {
                w.perf.net.clear_filters();
                w.perf.scroll = 0.0;
                w.perf.net.save(&mut app.store);
                w.table.dirty = true;
            }
            let Some(chosen) = w.table.choices.get_mut(&section) else { return network.then_some(()) };
            if chosen.iter().all(String::is_empty) {
                return network.then_some(());
            }
            chosen.iter_mut().for_each(String::clear);
            let chosen = chosen.clone();
            w.table.dirty = true;
            crate::filters::save(&mut app.store, section, &chosen);
            Some(())
        });
        if let Some(Some(())) = changed {
            refresh_now();
        }
        return;
    }
    let changed = with_app(|app| {
        let w = app.window.as_mut()?;
        let section = w.view.page;
        // A página Rede: os primeiros botões mudam as escolhas dos gráficos; os
        // outros são os da lista.
        let mut view = view;
        if section == sections::NETWORK && view >= w.graph_facets.len() {
            view -= w.graph_facets.len();
        } else if section == sections::NETWORK {
            let shown = w.graph_facets.get(view)?;
            let value = if shown.filter { crate::filters::clicked(shown, chip)? } else { shown.chips.get(chip)?.value.clone() };
            if shown.facet == crate::perf::NET_FACET_PERIOD {
                w.perf.layout.period = value.parse().unwrap_or(w.perf.layout.period);
                w.perf.layout.save(&mut app.store);
                return Some(());
            }
            if w.perf.net.choose(shown.facet, &value) {
                w.perf.scroll = 0.0; // outra interface é outra página: começa do alto
            }
            w.perf.net.save(&mut app.store);
            return Some(());
        }
        // A página Performance: as seções, o tipo de gráfico, o disco…
        if section == PAGE_PERFORMANCE {
            let shown = w.graph_facets.get(view)?;
            let (facet, value) = (shown.facet, shown.chips.get(chip)?.value.clone());
            w.perf.layout.choose(facet, &value, &app.metrics);
            w.perf.layout.save(&mut app.store);
            return Some(());
        }
        // A lista de processos tem os botões dela; as seções, os da tabela.
        let shown = if is_table(section) { w.table.facets.get(view)? } else { w.process_facets.get(view)? };
        let value = crate::filters::clicked(shown, chip)?;
        let facet = shown.facet;
        let count = crate::filters::facets(section).len();
        let chosen = w.table.choices.entry(section).or_default();
        chosen.resize(count, String::new());
        if chosen.get(facet) == Some(&value) {
            return None;
        }
        chosen[facet] = value;
        let chosen = chosen.clone();
        w.table.dirty = true;
        crate::filters::save(&mut app.store, section, &chosen);
        Some(())
    });
    if let Some(Some(())) = changed {
        refresh_now();
    }
}

/// F5: lê de novo a seção atual.
pub fn reload() {
    with_app(|app| app.window.as_mut().map(|w| w.table.stale = true));
    refresh_now();
}

/// Liga ou desliga a árvore lateral (a alternativa são as abas).
pub fn set_navigation(tree: bool) {
    let hwnd = with_app(|app| {
        app.set_option("window.nav_tree", tree);
        match app.window.as_mut() {
            Some(w) => {
                w.view.nav_tree = tree;
                Some(w.hwnd)
            }
            None => {
                app.view.nav_tree = tree;
                None
            }
        }
    });
    if let Some(Some(hwnd)) = hwnd {
        show_page();
        layout(hwnd);
    }
}

/// Se a navegação está em árvore.
pub fn navigation_tree() -> bool {
    with_app(|app| app.window.as_ref().map_or(app.view.nav_tree, |w| w.view.nav_tree)).unwrap_or(false)
}

/// O número de um ramo da árvore lateral no `lParam` do item dele (negativo: as
/// seções usam os outros).
const fn nav_branch(branch: usize) -> isize {
    -1 - branch as isize
}

/// Avisos da árvore lateral.
pub(super) fn nav_notify(header: &NMHDR, lparam: LPARAM) {
    if header.code == TVN_ITEMEXPANDEDW {
        // SAFETY: neste aviso, lparam aponta para um NMTREEVIEWW.
        let n = unsafe { &*(lparam.0 as *const NMTREEVIEWW) };
        let param = n.itemNew.lParam.0;
        if param < 0 {
            let branch = (-1 - param) as i32;
            let open = n.action.0 & TVE_EXPAND.0 != 0;
            with_app(|app| {
                let mut closed = saved_numbers(&app.store, NAV_CLOSED);
                if closed.contains(&branch) != open {
                    return;
                }
                closed.retain(|known| *known != branch);
                if !open {
                    closed.push(branch);
                }
                app.store.set(NAV_CLOSED, closed.iter().map(i32::to_string).collect::<Vec<_>>().join(","));
                app.store.save();
            });
        }
        return;
    }
    if header.code == TVN_SELCHANGEDW {
        // SAFETY: neste aviso, lparam aponta para um NMTREEVIEWW.
        let n = unsafe { &*(lparam.0 as *const NMTREEVIEWW) };
        // Sem item novo (seleção desfeita) não há para onde ir.
        if n.itemNew.hItem.0 != 0 && n.itemNew.lParam.0 >= 0 {
            set_page(n.itemNew.lParam.0 as usize);
        }
    }
}

/// O aviso no meio da lista vazia ("Carregando…", "Nada para mostrar").
fn draw_notice(list: HWND, hdc: HDC, text: &str, font: HFONT) {
    unsafe {
        let mut area = RECT::default();
        let _ = GetClientRect(list, &mut area);
        let mut header = RECT::default();
        let _ = GetClientRect(HWND(send(list, LVM_GETHEADER, 0, 0) as *mut c_void), &mut header);
        area.top += header.bottom;
        area.bottom = area.top + (area.bottom - area.top) * 2 / 3;
        let old = SelectObject(hdc, font.into());
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
        let mut text: Vec<u16> = crate::lang::tr(text).encode_utf16().collect();
        DrawTextW(hdc, &mut text, &mut area, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(hdc, old);
    }
}

/// Avisos da lista genérica.
pub(super) fn notify(hwnd: HWND, header: &NMHDR, lparam: LPARAM) -> LRESULT {
    match header.code {
        NM_CUSTOMDRAW => {
            let draw = unsafe { &mut *(lparam.0 as *mut NMLVCUSTOMDRAW) };
            return LRESULT(match draw.nmcd.dwDrawStage {
                CDDS_PREPAINT => (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as isize,
                CDDS_POSTPAINT => {
                    if let Some(Some((text, font))) = with_app(|app| app.window.as_ref().and_then(|w| w.table.notice().map(|text| (text, w.bold)))) {
                        draw_notice(header.hwndFrom, draw.nmcd.hdc, &text, font);
                    }
                    CDRF_DODEFAULT as isize
                }
                CDDS_ITEMPREPAINT => {
                    let index = draw.nmcd.dwItemSpec;
                    let node = with_app(|app| {
                        let w = app.window.as_ref()?;
                        let node = w.table.node(index)?;
                        // O primeiro nível em negrito, como os processos com filhos; o nome
                        // do dispositivo também, e na cor dele.
                        let font = if node.depth == 0 || node.device { w.bold } else { w.font };
                        let arrows = unsafe { send(w.list, LVM_GETIMAGELIST, LVSIL_STATE as usize, 0) };
                        Some((w.node_title(index)?, font, node.device, node.depth, node.expanded, HIMAGELIST(arrows), w.table.selected_index == Some(index)))
                    })
                    .flatten();
                    match node {
                        // O título do nó atravessa todas as colunas, com a seta na frente.
                        Some((title, font, device, depth, expanded, arrows, selected)) => unsafe {
                            let hdc = draw.nmcd.hdc;
                            let mut rect = RECT::default(); // left = LVIR_BOUNDS
                            send(header.hwndFrom, LVM_GETITEMRECT, index, &mut rect as *mut _ as isize);
                            let mut client = RECT::default();
                            let _ = GetClientRect(header.hwndFrom, &mut client);
                            rect.right = rect.right.max(client.right);
                            if selected {
                                let focused = GetFocus() == header.hwndFrom;
                                let brush = CreateSolidBrush(COLORREF(if focused { 0x00FFE8CC } else { 0x00D9D9D9 }));
                                FillRect(hdc, &rect, brush);
                                let _ = DeleteObject(brush.into());
                            } else {
                                FillRect(hdc, &rect, GetSysColorBrush(COLOR_WINDOW));
                            }
                            let side = arrow_side(header.hwndFrom);
                            rect.left += side * depth as i32;
                            let _ = ImageList_Draw(arrows, i32::from(expanded), hdc, rect.left, (rect.top + rect.bottom - side) / 2, ILD_TRANSPARENT);
                            let old = SelectObject(hdc, font.into());
                            SetBkMode(hdc, TRANSPARENT);
                            SetTextColor(hdc, COLORREF(if device { DEVICE_COLOR } else { GetSysColor(COLOR_WINDOWTEXT) }));
                            rect.left += side + side / 8;
                            let mut text: Vec<u16> = title.encode_utf16().collect();
                            DrawTextW(hdc, &mut text, &mut rect, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
                            SelectObject(hdc, old);
                            CDRF_SKIPDEFAULT as isize
                        },
                        // Novos e encerrados, com as cores da lista de processos.
                        None => {
                            let (mark, open) = with_app(|app| app.window.as_ref().map(|w| (w.table.mark(index), w.table.open(index)))).flatten().unwrap_or_default();
                            if let Some(mark) = mark {
                                fill_row(draw, highlight(mark as usize));
                            }
                            let after = if open.is_some() { CDRF_NOTIFYPOSTPAINT } else { CDRF_DODEFAULT };
                            let each = if with_app(|app| app.window.as_ref().is_some_and(|w| w.table.section == sections::SENSORS)) == Some(true) { CDRF_NOTIFYSUBITEMDRAW } else { CDRF_DODEFAULT };
                            (after | each) as isize
                        }
                    }
                }
                // O convite a pôr um limite ou a mostrar no popup, na cor de um link.
                stage if stage.0 == CDDS_ITEMPREPAINT.0 | CDDS_SUBITEM.0 => {
                    let (index, column) = (draw.nmcd.dwItemSpec, draw.iSubItem.max(0) as usize);
                    let invites = with_app(|app| app.window.as_ref().is_some_and(|w| w.invitation(index, column).is_some())) == Some(true);
                    draw.clrText = COLORREF(if invites { 0x00CC6600 } else { unsafe { GetSysColor(COLOR_WINDOWTEXT) } });
                    CDRF_DODEFAULT as isize
                }
                // A seta de uma medida com partes, por cima da linha já pintada.
                CDDS_ITEMPOSTPAINT => {
                    let index = draw.nmcd.dwItemSpec;
                    let arrow = with_app(|app| {
                        let w = app.window.as_ref()?;
                        Some((w.table.open(index)?, HIMAGELIST(unsafe { send(w.list, LVM_GETIMAGELIST, LVSIL_STATE as usize, 0) })))
                    });
                    if let Some((open, arrows)) = arrow.flatten() {
                        let (left, side) = row_arrow(header.hwndFrom, index);
                        let mut rect = RECT { left: windows::Win32::UI::Controls::LVIR_LABEL as i32, ..Default::default() };
                        unsafe {
                            send(header.hwndFrom, LVM_GETITEMRECT, index, &mut rect as *mut _ as isize);
                            let _ = ImageList_Draw(arrows, i32::from(open), draw.nmcd.hdc, left, (rect.top + rect.bottom - side) / 2, ILD_TRANSPARENT);
                        }
                    }
                    CDRF_DODEFAULT as isize
                }
                _ => CDRF_DODEFAULT as isize,
            });
        }
        LVN_GETDISPINFOW => {
            let info = unsafe { &mut *(lparam.0 as *mut NMLVDISPINFOW) };
            with_app(|app| app.window.as_mut().map(|w| w.display_table(&mut info.item)));
        }
        LVN_ITEMCHANGED => {
            let n = unsafe { &*(lparam.0 as *const NMLISTVIEW) };
            with_app(|app| app.window.as_mut().map(|w| w.table_selection(n)));
            panel::update(hwnd);
        }
        LVN_COLUMNCLICK => {
            let n = unsafe { &*(lparam.0 as *const NMLISTVIEW) };
            let clicked = n.iSubItem.max(0) as usize;
            let column = with_app(|app| app.window.as_ref().and_then(|w| w.table_cols.get(clicked).copied())).flatten().unwrap_or(clicked);
            sort_by(column);
        }
        NM_CLICK | NM_DBLCLK => {
            let n = unsafe { &*(lparam.0 as *const NMITEMACTIVATE) };
            let mut hit = LVHITTESTINFO { pt: n.ptAction, ..Default::default() };
            unsafe { send(header.hwndFrom, LVM_SUBITEMHITTEST, 0, &mut hit as *mut _ as isize) };
            let node = with_app(|app| app.window.as_ref().and_then(|w| w.table.node(hit.iItem.max(0) as usize).map(|node| node.depth))).flatten();
            if let Some(depth) = node.filter(|_| hit.iItem >= 0) {
                // Na seta, um clique; no resto do título, dois.
                let mut rect = RECT::default();
                unsafe { send(header.hwndFrom, LVM_GETITEMRECT, hit.iItem as usize, &mut rect as *mut _ as isize) };
                let side = arrow_side(header.hwndFrom);
                let left = rect.left + side * depth as i32;
                if (left..left + side).contains(&n.ptAction.x) || header.code == NM_DBLCLK {
                    toggle_node(hit.iItem as usize, None);
                }
            } else if hit.iItem >= 0 && on_row_arrow(header.hwndFrom, hit.iItem as usize, n.ptAction.x) {
                toggle_node(hit.iItem as usize, None);
            } else if hit.iItem >= 0 && hit.flags.0 & LVHT_ONITEMSTATEICON.0 != 0 {
                toggle_autorun(hwnd, hit.iItem as usize);
            } else if hit.iItem >= 0
                && let Some(Some(command)) = with_app(|app| app.window.as_ref()?.cell_command(hit.iItem as usize, hit.iSubItem.max(0) as usize))
            {
                // Um clique basta; o segundo de um duplo não desfaz o primeiro.
                if header.code == NM_CLICK {
                    run(hwnd, command);
                }
            } else if header.code == NM_DBLCLK {
                main_action(hwnd);
            }
        }
        LVN_KEYDOWN => {
            // Setas para os lados: recolhem e expandem o nó, como nos processos.
            // Barra de espaço: marca ou desmarca a caixa da linha selecionada.
            let key = unsafe { &*(lparam.0 as *const NMLVKEYDOWN) };
            let vkey = key.wVKey; // cópia: a estrutura é compactada
            if let Some(index) = with_app(|app| app.window.as_ref().and_then(|w| w.table.selected_index)).flatten() {
                match vkey {
                    k if k == VK_LEFT.0 || k == VK_RIGHT.0 => toggle_node(index, Some(k == VK_RIGHT.0)),
                    k if k == windows::Win32::UI::Input::KeyboardAndMouse::VK_SPACE.0 => toggle_autorun(hwnd, index),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    LRESULT(0)
}

/// A cor do nome de um dispositivo na árvore (0xBBGGRR): um azul escuro.
const DEVICE_COLOR: u32 = 0x00794E1F;

/// O lado da seta da árvore, e o recuo de cada nível: o dos ícones da lista.
fn arrow_side(list: HWND) -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(list).max(96)) }
}

/// Onde vai a seta de uma linha de dados com partes: colada no texto. Devolve
/// a posição e o lado.
fn row_arrow(list: HWND, index: usize) -> (i32, i32) {
    let side = arrow_side(list);
    // Com ícone, a seta vai antes dele.
    let iconic = with_app(|app| app.window.as_ref().and_then(|w| w.table.row(index).map(|row| !row.icon.is_empty()))).flatten().unwrap_or(false);
    let part = if iconic { windows::Win32::UI::Controls::LVIR_ICON } else { windows::Win32::UI::Controls::LVIR_LABEL };
    let mut rect = RECT { left: part as i32, ..Default::default() };
    unsafe { send(list, LVM_GETITEMRECT, index, &mut rect as *mut _ as isize) };
    (rect.left - side, side)
}

/// O clique em `x` foi na seta de uma linha de dados?
fn on_row_arrow(list: HWND, index: usize, x: i32) -> bool {
    let whole = with_app(|app| app.window.as_ref().is_some_and(|w| w.table.open(index).is_some())).unwrap_or(false);
    let (left, side) = row_arrow(list, index);
    whole && (left..left + side).contains(&x)
}

/// Muda a árvore da seção atual, grava e mostra.
fn change_tree(change: impl FnOnce(&mut crate::table::Table) -> bool) {
    let changed = with_app(|app| {
        let w = app.window.as_mut()?;
        if !change(&mut w.table) {
            return None;
        }
        w.table.dirty = true;
        w.table.save_tree(&mut app.store);
        Some(())
    });
    if changed.flatten().is_some() {
        refresh_now();
    }
}

fn toggle_node(index: usize, want: Option<bool>) {
    change_tree(|table| table.toggle(index, want));
}

pub(super) fn expand_all(expand: bool) {
    change_tree(|table| {
        let can = table.treeable() && table.in_tree();
        if can {
            table.toggle_all(expand);
        }
        can
    });
}

/// Alterna entre a árvore e a lista corrida.
pub(super) fn switch_tree() {
    change_tree(|table| {
        let section = table.section;
        if table.treeable() && !table.flat.remove(&section) {
            table.flat.insert(section);
        }
        table.treeable()
    });
}

/// Inverte a caixa de seleção da linha `index` da tela: faz o mesmo que
/// "Ativar"/"Desativar" do menu, e a lista é relida em seguida, de modo que
/// caixa, coluna "Ativo" e menu mostram sempre o mesmo estado.
fn toggle_autorun(hwnd: HWND, index: usize) {
    let Some((key, enabled)) = with_app(|app| {
        let window = app.window.as_ref()?;
        if window.table.section != SECTION_AUTORUNS {
            return None;
        }
        if window.table.mark(index) == Some(crate::table::Mark::Ended) {
            return None;
        }
        let row = window.table.row(index)?;
        Some((row.key.clone(), crate::autoruns::state(&row.key, &row.cells)?))
    })
    .flatten() else {
        return;
    };
    match crate::autoruns::set(&key, !enabled) {
        Ok(()) => reload(),
        Err(error) => unsafe {
            MessageBoxW(Some(hwnd), PCWSTR(localized(&error).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
        },
    }
}

/// Clique no cabeçalho da coluna (também aceito como mensagem, `CMD_SORT`).
pub(super) fn sort_by(column: usize) {
    with_app(|app| {
        let w = app.window.as_mut()?;
        let page = w.view.page;
        w.table.cycle_sort(column, SECTIONS[page].columns.get(column).is_some_and(|c| c.right));
        w.table.dirty = true;
        crate::table::save_sort(&mut app.store, page, w.table.sort());
        Some(())
    });
    sort_arrow();
    refresh_now();
}

/// Botão direito no cabeçalho: escolher as colunas da seção.
pub(super) fn on_header_menu(hwnd: HWND, at: POINT, clicked: Option<usize>) {
    let Some(Some((page, shown))) = with_app(|app| app.window.as_ref().map(|w| (w.view.page, w.table_cols.clone()))) else { return };
    let columns = SECTIONS[page].columns;
    // A primeira coluna leva o ícone e não sai.
    let clicked = clicked.and_then(|position| shown.get(position)).copied();
    let chosen = crate::ui::columns_menu(hwnd, at, clicked.map(|column| (columns[column].title, column != 0)), |menu| {
        for (column, definition) in columns.iter().enumerate() {
            let mut flags = MF_STRING;
            if shown.contains(&column) {
                flags |= MF_CHECKED;
            }
            if column == 0 {
                flags |= MF_GRAYED;
            }
            let _ = unsafe { AppendMenuW(menu, flags, CMD_COLUMN + column, PCWSTR(localized(definition.title).as_ptr())) };
        }
    });
    match chosen {
        0 => {}
        crate::ui::COLUMN_REMOVE => {
            if let Some(column) = clicked {
                toggle_column(column);
            }
        }
        crate::ui::COLUMN_DEFAULT => default_columns(),
        command => toggle_column(command - CMD_COLUMN),
    }
}

/// As colunas da seção atual voltam a ser as de costume, na ordem de costume; as larguras ficam.
fn default_columns() {
    capture_table_widths();
    let changed = with_app(|app| {
        let page = app.window.as_ref()?.view.page;
        if !is_table(page) {
            return None;
        }
        restore_columns(&mut app.store, page);
        app.store.save();
        Some(())
    });
    if changed.flatten().is_some() {
        relist();
    }
}

fn restore_columns(store: &mut crate::settings::Store, page: usize) {
    let key = |what: &str| format!("table.{page}.{what}");
    let widths = store.get(&key("widths")).unwrap_or("").to_string();
    for what in ["widths", "order", "hidden"] {
        store.remove(&key(what));
    }
    if let Some(layout) = sections::LAYOUTS.iter().find(|layout| layout.section == page) {
        adopt_columns(store, layout);
    }
    if !widths.is_empty() {
        store.set(&key("widths"), widths);
    }
}

#[cfg(test)]
#[test]
fn colunas_de_volta_ao_padrao() {
    for page in (0..SECTIONS.len()).filter(|page| is_table(*page)) {
        let read = |store: &crate::settings::Store, what: &str| store.get(&format!("table.{page}.{what}")).map(str::to_string);
        // Como fica para quem nunca mexeu em nada.
        let mut fresh = crate::settings::Store::default();
        migrate_columns(&mut fresh);
        let mut store = crate::settings::Store::default();
        let widths = vec!["7"; SECTIONS[page].columns.len()].join(",");
        for (what, value) in [("widths", widths.as_str()), ("order", "1,0"), ("hidden", "1")] {
            store.set(&format!("table.{page}.{what}"), value);
        }
        restore_columns(&mut store, page);
        assert_eq!((read(&store, "order"), read(&store, "hidden")), (read(&fresh, "order"), read(&fresh, "hidden")), "{}", SECTIONS[page].title);
        assert_eq!(read(&store, "widths"), Some(widths));
    }
}

/// Refaz as colunas da lista depois de mudar quais são.
fn relist() {
    table_columns();
    with_app(|app| app.window.as_mut().map(|w| w.table.dirty = true));
    refresh_now();
}

/// Mostra ou esconde uma coluna da seção atual, e grava a escolha.
pub(super) fn toggle_column(column: usize) {
    capture_table_widths();
    let changed = with_app(|app| {
        let page = app.window.as_ref()?.view.page;
        if !is_table(page) || column == 0 || column >= SECTIONS[page].columns.len() {
            return None;
        }
        let key = format!("table.{page}.hidden");
        let mut hidden = saved_numbers(&app.store, &key);
        match hidden.iter().position(|c| *c == column as i32) {
            Some(position) => {
                hidden.remove(position);
            }
            None => {
                hidden.push(column as i32);
                // Ordenar pelo que não se vê não se entende.
                let table = &mut app.window.as_mut()?.table;
                if table.sort().is_some_and(|(sorted, _)| sorted == column) {
                    table.unsort();
                    crate::table::save_sort(&mut app.store, page, None);
                }
            }
        }
        hidden.sort_unstable();
        let text: Vec<String> = hidden.iter().map(i32::to_string).collect();
        app.store.set(&key, text.join(","));
        app.store.save();
        Some(())
    });
    if changed.flatten().is_some() {
        relist();
    }
}

/// O processo a que a linha se refere (0 = nenhum).
fn pid_of(row: &Selected) -> u32 {
    match row.section {
        SECTION_TASKS | SECTION_WINDOWS => {
            let mut pid = 0u32;
            let handle = row.key.parse::<usize>().unwrap_or(0);
            unsafe { GetWindowThreadProcessId(HWND(handle as *mut c_void), Some(&mut pid)) };
            pid
        }
        SECTION_CONNECTIONS => row.cells.get(1).and_then(|c| c.parse().ok()).unwrap_or(0),
        SECTION_SERVICES => row.cells.get(4).and_then(|c| c.parse().ok()).unwrap_or(0),
        SECTION_HISTORY => row.cells.get(3).and_then(|c| c.parse().ok()).unwrap_or(0),
        SECTION_FILES => row.cells.get(1).and_then(|c| c.parse().ok()).unwrap_or(0),
        SECTION_AUTORUNS => crate::autoruns::pid(&row.cells),
        sections::USAGE => row.cells.get(crate::usage::CELL_PID).and_then(|c| c.parse().ok()).unwrap_or(0),
        SECTION_GPU => crate::gpu::row_pid(&row.key),
        sections::NETWORK => crate::network::pid_of(&row.key).unwrap_or(0),
        _ => 0,
    }
}

/// Botão direito numa linha da lista genérica.
/// Duplo clique ou Enter: a ação principal da seção.
pub(super) fn main_action(hwnd: HWND) {
    if let Some(row) = selected() {
        let command = match row.section {
            SECTION_TASKS | SECTION_WINDOWS => T_FRONT,
            SECTION_CONNECTIONS => T_GOTO,
            sections::NETWORK if pid_of(&row) != 0 => T_GOTO,
            SECTION_USERS if crate::accounts::is_session(&row.key) => T_MESSAGE,
            SECTION_WMI => T_OPEN,
            SECTION_COMPARISON if row.key == "back" => T_OPEN,
            SECTION_IMAGES if row.key == "creating" => T_IMAGE_PRESENT,
            SECTION_IMAGES if crate::extras::marked_image().is_some_and(|marked| marked != row.key) => T_IMAGE_COMPARE,
            SECTION_IMAGES => T_IMAGE_MARK,
            sections::SENSORS if crate::sensors::measures(&row.cells) => T_SENSOR_LIMITS,
            sections::USAGE if crate::usage::name_of(&row.key).is_some() => T_USAGE_PERIODS,
            _ if !row.file.is_empty() => T_PROPERTIES,
            _ => 0,
        };
        if command != 0 {
            run(hwnd, command);
        }
    }
}

/// Troca o conteúdo da lista por outro nível (classe, instâncias…): limpa o
/// filtro, que era do nível anterior, e relê.
pub fn navigate() {
    if let Some(Some(edit)) = with_app(|app| app.window.as_ref().map(|w| w.filter_edit)) {
        unsafe {
            let _ = SetWindowTextW(edit, PCWSTR::null());
        }
    }
    with_app(|app| app.window.as_mut().map(|w| w.table.selected = None));
    reload();
}

pub(super) fn on_menu(hwnd: HWND, at: POINT) {
    let row = selected();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, enabled: bool| {
            let flags = if enabled { MF_STRING } else { MF_STRING | MF_GRAYED };
            let _ = AppendMenuW(menu, flags, id, PCWSTR(localized(text).as_ptr()));
        };
        let separator = || {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        };
        let check = |menu: HMENU, id: usize, text: &str, checked: bool, enabled: bool| {
            let mut flags = if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            if !enabled {
                flags = flags | MF_GRAYED;
            }
            let _ = AppendMenuW(menu, flags, id, PCWSTR(localized(text).as_ptr()));
        };
        let sub = |title: &str, fill: &dyn Fn(HMENU)| {
            if let Ok(sub) = CreatePopupMenu() {
                fill(sub);
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized(title).as_ptr()));
            }
        };
        // Tipo de inicialização de serviço ou driver (driver não tem o atraso).
        let start_types = |current: &str, driver: bool| {
            sub("Tipo de inicialização", &|s| {
                for (i, (name, _, delayed)) in START_TYPES.iter().enumerate() {
                    if !(driver && *delayed) {
                        check(s, T_START_TYPE + i, name, current == *name, true);
                    }
                }
            });
        };
        // Estado, topo e opacidade da janela da linha.
        let window_items = |row: &Selected| {
            let window = HWND(row.key.parse::<usize>().unwrap_or(0) as *mut c_void);
            add(T_MINIMIZE, "Minimizar", true);
            add(T_MAXIMIZE, "Maximizar", true);
            add(T_RESTORE, "Restaurar", true);
            add(T_POINT_OUT, "Mostrar onde ela está", crate::actions::is_visible(window));
            add(T_BRING, "Trazer para dentro da tela", true);
            add(T_NEXT_MONITOR, "Passar para o outro monitor", crate::windowlist::locate::many_monitors());
            check(menu, T_TOPMOST, "Sempre no topo", crate::actions::is_topmost(window), true);
            add(T_HIDE, if crate::actions::is_visible(window) { "Ocultar janela" } else { "Mostrar janela" }, true);
            sub("Opacidade", &|s| {
                for (i, percent) in OPACITIES.iter().enumerate() {
                    check(s, T_OPACITY + i, &format!("{percent} %"), false, true);
                }
            });
            add(T_INSIDE, "Janelas dentro desta…", true);
        };
        // Os processos que carregam o módulo da linha (Módulos).
        let mut module_pids: Vec<u32> = Vec::new();
        let page = with_app(|app| app.window.as_ref().map(|w| w.view.page)).flatten().unwrap_or(0);
        if page == SECTION_IMAGES {
            // Criar não depende de linha selecionada.
            let busy = crate::extras::creating_image();
            if let Ok(sub) = CreatePopupMenu() {
                for (i, text) in ["Arquivos (Windows e programas)", "Registro", "Arquivos e registro"].iter().enumerate() {
                    let flags = if busy { MF_STRING | MF_GRAYED } else { MF_STRING };
                    let _ = AppendMenuW(sub, flags, T_IMAGE_CREATE + i, PCWSTR(localized(text).as_ptr()));
                }
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Criar imagem").as_ptr()));
            }
            add(T_IMAGE_CANCEL, "Cancelar criação", busy);
            separator();
        }
        if let Some(row) = &row {
            let has_pid = pid_of(row) != 0;
            match row.section {
                SECTION_IMAGES if row.key != "creating" => {
                    let marked = crate::extras::marked_image();
                    let this = marked.as_deref() == Some(row.key.as_str());
                    add(T_IMAGE_MARK, if this { "Desmarcar" } else { "Marcar para comparação" }, true);
                    add(T_IMAGE_COMPARE, "Comparar com a marcada", marked.is_some() && !this);
                    add(T_IMAGE_NOW, "Comparar com o estado de agora", !crate::extras::creating_image());
                    add(T_IMAGE_DELETE, "Excluir imagem…", true);
                    separator();
                }
                sections::SENSORS => {
                    // Primeiro, por ser também o duplo clique.
                    add(T_SENSOR_LIMITS, "Limites e aviso deste sensor…", crate::sensors::measures(&row.cells));
                    separator();
                }
                SECTION_COMPARISON if row.key == "back" => {
                    add(T_OPEN, "Voltar para as imagens", true);
                    separator();
                }
                SECTION_TASKS => {
                    add(T_FRONT, "Alternar para", true);
                    add(T_CLOSE, "Encerrar tarefa", true);
                    window_items(row);
                    add(T_GOTO, "Ir para o processo", has_pid);
                    separator();
                }
                SECTION_WINDOWS => {
                    add(T_FRONT, "Trazer para frente", true);
                    add(T_CLOSE, "Fechar janela", true);
                    window_items(row);
                    add(T_GOTO, "Ir para o processo", has_pid);
                    separator();
                }
                SECTION_CONNECTIONS => {
                    // O Windows só derruba conexão TCP IPv4 estabelecida.
                    let tcp = crate::connections::is_socket(&row.key) && row.cells.get(2).is_some_and(|kind| kind == "TCP") && row.cells.get(5).is_some_and(|to| !to.is_empty());
                    add(T_TCP_CLOSE, "Encerrar conexão", tcp);
                    add(T_GOTO, "Ir para o processo", has_pid);
                    separator();
                }
                SECTION_SERVICES => {
                    let pausable = has_pid && crate::actions::service_pausable(&row.key);
                    add(T_START, "Iniciar serviço", !has_pid);
                    add(T_STOP, "Parar serviço", has_pid);
                    add(T_RESTART, "Reiniciar serviço", has_pid);
                    add(T_PAUSE, "Pausar serviço", pausable);
                    add(T_CONTINUE, "Continuar serviço", pausable);
                    start_types(row.cells.get(1).map_or("", String::as_str), false);
                    add(T_SERVICE_DELETE, "Excluir serviço…", true);
                    add(T_GOTO, "Ir para o processo", has_pid);
                    separator();
                }
                // Os dispositivos, os filtros e os pacotes não se iniciam nem param.
                SECTION_DRIVERS if crate::devices::is_service(&row.key) => {
                    add(T_START, "Iniciar driver", true);
                    add(T_STOP, "Parar driver…", true);
                    start_types(row.cells.get(1).map_or("", String::as_str), true);
                    separator();
                }
                SECTION_MODULES => {
                    // Um submenu de ações por processo que carrega o módulo.
                    let pids: Vec<u32> = row.cells.get(3).map(|c| c.split(',').filter_map(|pid| pid.trim().parse().ok()).collect()).unwrap_or_default();
                    // Os primeiros: com todos, o menu de uma biblioteca comum não caberia na tela.
                    for pid in pids.into_iter().take(12) {
                        let Some(target) = super::target_of(pid) else { continue };
                        if let Ok(sub) = CreatePopupMenu() {
                            super::fill_process_menu(sub, &target, MODULE_PROCESS + module_pids.len() * 1000, false);
                            let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                            let unload = MODULE_PROCESS + module_pids.len() * 1000 + MODULE_UNLOAD;
                            let _ = AppendMenuW(sub, MF_STRING, unload, PCWSTR(localized("Descarregar este módulo do processo…").as_ptr()));
                            let title = format!("Processo: {} (PID {pid})", target.name);
                            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized(&title).as_ptr()));
                            module_pids.push(pid);
                        }
                    }
                    add(T_KILL_USERS, "Finalizar todos os processos que carregam este módulo…", true);
                    separator();
                }
                SECTION_AUTORUNS => {
                    // RunOnce não tem lista de aprovação: fica cinza.
                    let service = crate::autoruns::service_name(&row.key).is_some();
                    let state = crate::autoruns::state(&row.key, &row.cells);
                    let (can, enabled) = (state.is_some(), state == Some(true));
                    let (on, off) = if row.key.starts_with("task|") {
                        ("Ativar a tarefa", "Desativar a tarefa")
                    } else if row.key.starts_with("shellext|") {
                        ("Ativar a extensão", "Desativar a extensão (bloquear)")
                    } else {
                        ("Ativar na inicialização", "Desativar na inicialização")
                    };
                    if service {
                        let when = crate::autoruns::service_start(&row.key);
                        start_types(when, crate::autoruns::is_driver(&row.key));
                    } else {
                        add(T_ENABLE, on, can && !enabled);
                        add(T_DISABLE, off, can && enabled);
                        add(T_AUTORUN_DELAY, crate::autoruns::newitem::DELAY_LABEL, crate::autoruns::newitem::delayable(&row.key, &row.cells));
                    }
                    separator();
                    use crate::autoruns::Origin;
                    let kind = crate::autoruns::origin(&row.key);
                    // Extensões e pontos fixos (Winlogon, LSA…) são só de leitura.
                    let editable = !matches!(kind, Origin::Extension | Origin::Fixed | Origin::Store | Origin::Service);
                    add(T_AUTORUN_RUN, if kind == Origin::Task { "Executar a tarefa agora" } else { "Executar agora" }, editable);
                    let delete = match kind {
                        Origin::Task => "Excluir a tarefa…",
                        Origin::Folder => "Excluir o atalho (vai para a Lixeira)…",
                        _ => "Excluir a entrada…",
                    };
                    add(T_AUTORUN_DELETE, delete, editable);
                    add(T_REGEDIT, "Abrir no Editor do Registro", crate::autoruns::registry_path(&row.key).is_some());
                    add(T_GOTO, "Ir para o processo", has_pid);
                    separator();
                }
                SECTION_UNINSTALLERS => {
                    // O que não diz como sair (os da Loja, componentes) fica só para ver.
                    let listed = crate::programs::registry_path(&row.key).is_some();
                    let cell = |column: usize| row.cells.get(column).is_some_and(|text| !text.trim().is_empty());
                    add(T_UNINSTALL, "Desinstalar…", cell(crate::programs::CELL_COMMAND));
                    add(T_UNINSTALL_MODIFY, "Modificar ou reparar…", !crate::programs::value(&row.key, "ModifyPath").is_empty());
                    separator();
                    add(T_UNINSTALL_FOLDER, "Abrir a pasta de instalação", cell(crate::programs::CELL_FOLDER));
                    add(T_PROFILE_SIZE, "Medir o tamanho da pasta", !crate::programs::measurable(&row.key, &row.cells).is_empty());
                    add(T_REGEDIT, "Abrir no Editor do Registro", listed);
                    add(T_UNINSTALL_REMOVE, "Remover a entrada da lista…", listed);
                    separator();
                }
                SECTION_USERS if crate::accounts::is_session(&row.key) => {
                    let other = row.key.parse::<u32>().is_ok_and(|session| session != sections::current_session());
                    add(T_MESSAGE, "Enviar mensagem…", true);
                    // Só faz sentido para a sessão de outro usuário.
                    add(T_CONNECT, "Conectar…", other);
                    add(T_DISCONNECT, "Desconectar…", true);
                    add(T_LOGOFF, "Fazer logoff…", true);
                    // Bloquear só existe para a própria sessão; a de outro
                    // usuário volta para a tela de logon com "Desconectar".
                    add(T_LOCK, "Bloquear", !other);
                    // "Controle remoto": a sombra da Área de Trabalho Remota.
                    sub("Controle remoto", &|s| {
                        check(s, T_SHADOW_VIEW, "Só ver a sessão…", false, other);
                        check(s, T_SHADOW_CONTROL, "Controlar a sessão…", false, other);
                    });
                    separator();
                    add(T_USER_ACCOUNTS, "Contas de usuário do Windows", true);
                    separator();
                }
                SECTION_USERS => {
                    let folder = crate::accounts::profile_folder(&row.key, &row.cells);
                    if !folder.is_empty() {
                        add(T_PROFILE_SIZE, "Medir o tamanho da pasta", !row.file.is_empty());
                    }
                    add(T_USER_ACCOUNTS, "Contas de usuário do Windows", true);
                    separator();
                }
                SECTION_HISTORY => {
                    add(T_GOTO, "Ir para o processo", has_pid);
                    add(T_HISTORY_CLEAR, "Limpar o histórico", true);
                    separator();
                }
                SECTION_WMI => {
                    let can = ["ns:", "class:", "back", crate::extras::PARENT, crate::extras::QUERY].iter().any(|prefix| row.key.starts_with(prefix));
                    add(T_OPEN, if row.key == "back" { "Voltar" } else { "Abrir" }, can);
                    if row.key != crate::extras::QUERY {
                        add(T_WMI_QUERY, "Escrever uma consulta WQL…", true);
                    }
                    separator();
                }
                SECTION_FILES => {
                    // Do mais educado ao mais bruto. O que só está mapeado não tem identificador a fechar.
                    let holders = if crate::openfiles::file_of(&row.key, &row.cells).is_some() { crate::openfiles::holders(&row.cells) } else { vec![pid_of(row)] };
                    let ours = |pid: &u32| *pid > 4 && *pid != std::process::id();
                    add(T_HOLDER_ASK, "Pedir ao programa que feche", holders.first().is_some_and(ours));
                    add(T_CLOSE_HANDLE, "Fechar identificador…", crate::openfiles::closable(&row.key));
                    add(T_HOLDER_END, "Finalizar o processo que está com ele…", holders.first().is_some_and(ours));
                    add(T_HOLDERS_END, "Finalizar todos os que estão com ele…", holders.iter().filter(|pid| ours(pid)).count() > 1);
                    separator();
                    add(T_GOTO, "Ir para o processo", has_pid);
                    separator();
                }
                sections::INFORMATION => {
                    if let Some((_, allowed)) = crate::awake::waker(&row.key, &row.cells) {
                        check(menu, T_WAKER, "Pode acordar o computador", allowed, true);
                        separator();
                    }
                }
                sections::NETWORK => {
                    add(T_GOTO, "Ir para o processo", has_pid);
                    separator();
                }
                _ => {}
            }
            // As ações de processo, para as linhas que são de um processo vivo.
            if let Some(target) = Some(pid_of(row)).filter(|pid| *pid != 0).and_then(super::target_of) {
                if let Ok(sub) = CreatePopupMenu() {
                    super::fill_process_menu(sub, &target, CMD_ROW_PROCESS, false);
                    let title = format!("Processo: {} (PID {})", target.name, target.pid);
                    let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized(&title).as_ptr()));
                    separator();
                }
            }
            add(T_EXPLORE, "Explorar pasta do arquivo", !row.file.is_empty());
            add(T_PROPERTIES, "Propriedades do arquivo", !row.file.is_empty());
            add(T_WHO, crate::openfiles::who::LABEL, !row.file.is_empty());
            add(T_WEB, "Pesquisar na web", true);
            add(T_COPY, "Copiar linha", true);
            add(T_COPY_PATH, "Copiar caminho do arquivo", !row.file.is_empty());
            // As ferramentas plugadas pelo usuário, para linhas com processo ou arquivo.
            if let Ok(sub) = CreatePopupMenu() {
                let tools = with_app(|app| crate::tools::load(&app.store)).unwrap_or_default();
                let usable = has_pid || !row.file.is_empty();
                for (i, tool) in tools.iter().enumerate().take(32) {
                    let flags = if usable { MF_STRING } else { MF_STRING | MF_GRAYED };
                    let _ = AppendMenuW(sub, flags, T_TOOL + i, PCWSTR(wide(&tool.name).as_ptr()));
                }
                if !tools.is_empty() {
                    let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                }
                let _ = AppendMenuW(sub, MF_STRING, T_TOOLS, PCWSTR(localized("Configurar ferramentas…").as_ptr()));
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Ferramentas").as_ptr()));
            }
            separator();
        }
        if page == SECTION_HISTORY {
            add(T_HISTORY_OPTIONS, "Opções do histórico…", true);
            separator();
        }
        if page == sections::USAGE {
            if row.as_ref().is_some_and(|row| crate::usage::name_of(&row.key).is_some()) {
                add(T_USAGE_PERIODS, "Uso hora a hora, dia a dia e mês a mês…", true);
            }
            add(T_USAGE_CLEAR, "Limpar o que foi guardado…", true);
            add(T_HISTORY_OPTIONS, "Opções do histórico…", true);
            separator();
        }
        if page == SECTION_AUTORUNS {
            add(T_AUTORUN_NEW, crate::autoruns::newitem::LABEL, true);
            separator();
        }
        if page == SECTION_FILES {
            check(menu, T_SHELL, crate::openfiles::shell::LABEL, crate::openfiles::shell::on(), true);
            separator();
        }
        if page == SECTION_CONNECTIONS {
            check(menu, T_DELAY, crate::connections::DELAY_LABEL, crate::connections::measures_delay(), true);
            check(menu, T_OWNERS, crate::connections::owners::LABEL, crate::connections::owners::on(), true);
            check(menu, T_REPLIES, crate::network::REPLIES_LABEL, crate::network::measures(), true);
            separator();
        }
        // A placa da linha, ou a escolhida no alto da página.
        let mut interface = String::new();
        if page == sections::NETWORK {
            let of_row = row.as_ref().and_then(|row| crate::network::card_of(&row.key));
            interface = of_row.or_else(|| with_app(|app| app.window.as_ref().map(|w| w.perf.net.interface.clone())).flatten()).unwrap_or_default();
            if let Some(view) = with_app(|app| app.window.as_ref().map(|w| w.perf.net.clone())).flatten() {
                crate::perf::parts_menu(menu, &view);
            }
            crate::perf::net_tools(menu, &interface);
            separator();
        }
        if page == sections::SENSORS {
            let icon = selected().is_some_and(|row| with_app(|app| app.metrics.sensors.find(&row.key).is_some()) == Some(true));
            if selected().is_some_and(|row| row.key.starts_with(crate::outside::DEVICE)) {
                add(T_OUTSIDE_ICON, "Mostrar no ícone da fonte dele (primeiro sensor)", icon);
                add(T_OUTSIDE_ICON + 1, "Mostrar no ícone da fonte dele (segundo sensor)", icon);
            }
            add(T_SENSOR_ICON, "Mostrar no ícone da bandeja (primeiro sensor)", icon);
            add(T_SENSOR_ICON + 1, "Mostrar no ícone da bandeja (segundo sensor)", icon);
            // Os ícones de sensores que se acrescentaram, sob um nó só.
            let more = crate::trayicons::heat_slots();
            for (at, slot) in more.iter().enumerate().skip(1) {
                crate::branch::submenu(menu, &format!("Ícone de sensores ({})", slot.id), false, |sub| {
                    check(sub, T_SENSOR_MORE_ICON + at * 2 - 2, "Primeiro sensor", false, icon);
                    check(sub, T_SENSOR_MORE_ICON + at * 2 - 1, "Segundo sensor", false, icon);
                });
            }
            add(T_SENSOR_NEW_ICON, "Mostrar num ícone só dele", icon && more.len() < crate::trayicons::MOST_HEAT);
            let shown = selected().is_some_and(|row| row.cells.get(crate::sensors::CELL_POPUP).is_some_and(|shown| !shown.is_empty()));
            check(menu, T_SENSOR_POPUP, "Mostrar no popup", shown, icon || shown);
            separator();
            add(T_OUTSIDE, crate::outsidebox::LABEL, true);
            add(T_SENSORS_KERNEL, "Leitura direta (PawnIO)…", true);
            add(T_SENSORS_RESET, "Zerar mínimos, médias e máximos", true);
            add(T_SENSORS_OPTIONS, "Avisos e gravação…", true);
            separator();
        }
        if let Some(tree) = super::tree_state() {
            for (id, text) in super::menu::TREE_ITEMS {
                check(menu, id, text, id == super::menu::M_TREE && tree, id == super::menu::M_TREE || tree);
            }
            separator();
        }
        add(T_RELOAD, "Atualizar\tF5", true);
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        if crate::perf::is_net_tool(command) && page == sections::NETWORK {
            crate::perf::net_tool(hwnd, command, interface);
        } else if crate::perf::is_net_part(command) && page == sections::NETWORK {
            if let Some(perf) = with_app(|app| app.window.as_ref().map(|w| w.perf.hwnd)).flatten() {
                crate::perf::command(perf, command);
            }
        } else if command >= MODULE_PROCESS {
            if let Some(&pid) = module_pids.get((command - MODULE_PROCESS) / 1000) {
                match (command - MODULE_PROCESS) % 1000 {
                    MODULE_UNLOAD => unload_module(hwnd, pid),
                    action => super::run_for_pid(hwnd, pid, 1000 + action),
                }
                reload();
            }
        } else if (super::menu::FIRST..=super::menu::LAST).contains(&command) {
            super::menu::run(hwnd, command);
        } else if (CMD_ROW_PROCESS..3000).contains(&command) {
            run_row_process(hwnd, command);
        } else if command != 0 {
            run(hwnd, command);
        }
    }
}

/// Pede ao processo que solte o módulo da linha selecionada (Módulos).
fn unload_module(hwnd: HWND, pid: u32) {
    let (Some(row), Some(target)) = (selected(), super::target_of(pid)) else { return };
    let module = row.cells.first().cloned().unwrap_or_default();
    let who = format!("{} (PID {pid})", target.name);
    let question = format!(
        "Descarregar {module} de {who}?\n\nO programa não é avisado: se ainda usar o módulo, trava ou fecha na hora, e o que não foi salvo se perde."
    );
    let asked = unsafe { MessageBoxW(Some(hwnd), PCWSTR(localized(&question).as_ptr()), w!("Explore your System"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) };
    if asked != IDYES {
        return;
    }
    let text = match crate::actions::unload_module(pid, target.create, &row.file) {
        Ok(true) => return,
        Ok(false) => format!("{who} continua com {module} carregado: o programa o carregou na partida ou o segura por mais de uma referência."),
        Err(error) => format!("Não foi possível descarregar {module} de {who}.\n\n{error}"),
    };
    unsafe {
        MessageBoxW(Some(hwnd), PCWSTR(localized(&text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

/// Uma ação de processo sobre o processo da linha selecionada.
pub(super) fn run_row_process(hwnd: HWND, command: usize) {
    let Some(row) = selected() else { return };
    let pid = pid_of(&row);
    if pid != 0 {
        super::run_for_pid(hwnd, pid, command - CMD_ROW_PROCESS + 1000);
        reload();
    }
}

/// Executa uma ação sobre a linha selecionada da lista genérica.
pub(super) fn run(hwnd: HWND, command: usize) {
    if command == T_RELOAD {
        // Nas fichas, F5 relê também o que é fixo.
        match with_app(|app| app.window.as_ref().map(|w| w.view.page)).flatten() {
            Some(SECTION_GPU) => crate::gpu::invalidate(),
            Some(crate::sections::DISKS) => crate::disks::invalidate(),
            Some(crate::sections::NETWORK) => crate::network::invalidate(),
            Some(SECTION_USERS) => crate::accounts::invalidate(),
            Some(crate::sections::INFORMATION) => crate::information::invalidate(),
            Some(crate::sections::SECURITY) => crate::security::invalidate(),
            Some(crate::sections::HARDWARE) => crate::hardware::invalidate(),
            Some(crate::sections::SENSORS) => crate::outside::hurry(),
            _ => {}
        }
        return reload();
    }
    if command == T_TOOLS {
        return crate::tools::open(Some(hwnd));
    }
    if command == T_SENSORS_RESET {
        with_app(|app| app.metrics.sensors.reset_ranges());
        return reload();
    }
    if command == T_SENSORS_OPTIONS {
        return crate::options::open_page(crate::options::PAGE_SENSORS);
    }
    if command == T_SENSOR_LIMITS {
        if let Some(row) = selected() {
            crate::limits::open(hwnd, &row.key);
        }
        return;
    }
    if command == T_SENSOR_POPUP {
        if let Some(row) = selected() {
            crate::toggle_popup_sensor(&row.key);
        }
        return reload();
    }
    if let Some(place) = command.checked_sub(T_SENSOR_ICON).filter(|place| *place < 2) {
        if let Some(row) = selected() {
            crate::trayicons::show_sensor(&crate::trayicons::Slot::heat(""), place, row.key);
        }
        return;
    }
    if let Some(at) = command.checked_sub(T_SENSOR_MORE_ICON).filter(|at| *at < 2 * crate::trayicons::MOST_HEAT) {
        if let (Some(row), Some(slot)) = (selected(), crate::trayicons::heat_slots().get(at / 2 + 1)) {
            crate::trayicons::show_sensor(slot, at % 2, row.key);
        }
        return;
    }
    if command == T_SENSOR_NEW_ICON {
        if let Some(row) = selected()
            && let Some(slot) = crate::trayicons::add_heat()
        {
            crate::trayicons::show_sensor(&slot, 0, row.key);
        }
        return;
    }
    if let Some(place) = command.checked_sub(T_OUTSIDE_ICON).filter(|place| *place < 2) {
        if let Some(row) = selected()
            && let Some(id) = row.key.strip_prefix(crate::outside::DEVICE).and_then(|rest| rest.split('|').next())
        {
            crate::trayicons::show_sensor(&crate::trayicons::Slot::source(id), place, row.key.clone());
        }
        return;
    }
    if command == T_OUTSIDE {
        return crate::outsidebox::open(hwnd);
    }
    if command == T_SENSORS_KERNEL {
        return crate::kernel::setup(hwnd);
    }
    if command == T_DELAY {
        let on = !crate::connections::measures_delay();
        crate::connections::set_delay(on);
        with_app(|app| app.set_option(crate::connections::DELAY_KEY, on));
        return reload();
    }
    if command == T_AUTORUN_NEW {
        return crate::autoruns::newitem::open(hwnd, "");
    }
    if command == T_SHELL {
        crate::openfiles::shell::choose(hwnd, !crate::openfiles::shell::on());
        return;
    }
    if command == T_OWNERS {
        let on = !crate::connections::owners::on();
        if on && !crate::connections::owners::accept(hwnd) {
            return;
        }
        crate::connections::owners::set(on);
        with_app(|app| app.set_option(crate::connections::owners::KEY, on));
        return reload();
    }
    if command == T_REPLIES {
        let on = !crate::network::measures();
        crate::network::set_measure(on);
        with_app(|app| app.set_option(crate::network::REPLIES_KEY, on));
        return reload();
    }
    if command == T_HISTORY_OPTIONS {
        return crate::options::open_page(crate::options::PAGE_HISTORY);
    }
    let warn = |text: &str| unsafe {
        MessageBoxW(Some(hwnd), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    };
    // Criar e cancelar imagens não dependem da linha selecionada.
    if (T_IMAGE_CREATE..T_IMAGE_CREATE + 3).contains(&command) {
        match crate::extras::create_image(command - T_IMAGE_CREATE) {
            Ok(()) => reload(),
            Err(error) => warn(&error),
        }
        return;
    }
    if command == T_IMAGE_CANCEL {
        return crate::extras::cancel_image();
    }
    if command == T_IMAGE_PRESENT {
        // Quem já foi olhar outra página não é tirado dela: a linha fica à espera do duplo clique.
        let here = with_app(|app| app.window.as_ref().map(|w| w.view.page)).flatten() == Some(SECTION_IMAGES);
        if here && crate::extras::show_present() {
            set_page(SECTION_COMPARISON);
        }
        return;
    }
    let Some(row) = selected() else { return };
    // Nem toda linha dos Drivers é um serviço, nem toda linha dos Usuários é uma sessão.
    let foreign = match command {
        T_START | T_STOP | T_START_TYPE..=T_SERVICE_DELETE => row.section == SECTION_DRIVERS && !crate::devices::is_service(&row.key),
        T_MESSAGE | T_CONNECT | T_SHADOW_VIEW | T_SHADOW_CONTROL | T_DISCONNECT | T_LOGOFF => row.section == SECTION_USERS && !crate::accounts::is_session(&row.key),
        _ => false,
    };
    if foreign {
        return;
    }
    let confirm = |text: &str| unsafe {
        MessageBoxW(Some(hwnd), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES
    };
    let window_of = |row: &Selected| HWND(row.key.parse::<usize>().unwrap_or(0) as *mut c_void);
    match command {
        T_FRONT if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => process::bring_to_front(window_of(&row)),
        // Pede para fechar, como o X da janela: o programa pode perguntar se salva.
        T_CLOSE if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => unsafe {
            let _ = PostMessageW(Some(window_of(&row)), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        T_GOTO => go_to_process(pid_of(&row)),
        T_MINIMIZE | T_MAXIMIZE | T_RESTORE if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => {
            let show = match command {
                T_MINIMIZE => 6, // SW_MINIMIZE
                T_MAXIMIZE => 3, // SW_MAXIMIZE
                _ => 9,          // SW_RESTORE
            };
            crate::actions::show_window(window_of(&row), show);
        }
        T_POINT_OUT if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => {
            if !crate::windowlist::point_out(window_of(&row)) {
                warn("Ela não está à vista: minimizada, oculta, em outra área de trabalho ou fora de todos os monitores.");
            }
        }
        T_BRING if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => crate::windowlist::locate::bring(window_of(&row)),
        T_NEXT_MONITOR if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => crate::windowlist::locate::next_monitor(window_of(&row)),
        T_TOPMOST if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => {
            let window = window_of(&row);
            if let Err(error) = crate::actions::set_topmost(window, !crate::actions::is_topmost(window)) {
                warn(&error.message());
            }
        }
        T_INSIDE if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => {
            let handle = window_of(&row).0 as usize;
            let title = format!("Janelas dentro de {}", crate::windowlist::called(handle));
            let note = "Os controles e as outras janelas que ela tem dentro, em qualquer profundidade. As posições contam do canto dela.";
            crate::sheet::open(hwnd, &title, note, &crate::windowlist::INSIDE, std::sync::Arc::new(move || crate::windowlist::inside(handle)));
        }
        T_HIDE if matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => {
            let window = window_of(&row);
            // SW_HIDE; SW_SHOWNA mostra sem roubar o foco.
            let hide = crate::actions::is_visible(window);
            crate::actions::show_window(window, if hide { 0 } else { 8 });
            crate::windowlist::note_hidden(window, hide);
            reload();
        }
        c if (T_OPACITY..T_OPACITY + OPACITIES.len()).contains(&c) && matches!(row.section, SECTION_TASKS | SECTION_WINDOWS) => {
            if let Err(error) = crate::actions::set_opacity(window_of(&row), OPACITIES[c - T_OPACITY]) {
                warn(&error.message());
            }
        }
        T_PAUSE | T_CONTINUE if row.section == SECTION_SERVICES => match crate::actions::service_pause(&row.key, command == T_PAUSE) {
            Ok(()) => reload(),
            Err(error) => warn(&error),
        },
        c if (T_START_TYPE..T_START_TYPE + START_TYPES.len()).contains(&c) && (matches!(row.section, SECTION_SERVICES | SECTION_DRIVERS) || crate::autoruns::service_name(&row.key).is_some()) => {
            let (label, start, delayed) = START_TYPES[c - T_START_TYPE];
            let name = row.cells.first().cloned().unwrap_or_default();
            // Driver, ou desativar: pergunta antes — o sistema pode depender dele.
            let risky = row.section == SECTION_DRIVERS || crate::autoruns::is_driver(&row.key) || start == 4;
            let question = format!(
                "Mudar a inicialização de \"{name}\" para {label}?\n\nO Windows ou outros programas podem depender dele; a mudança vale a partir da próxima partida."
            );
            if !risky || confirm(&question) {
                match crate::actions::service_start_type(crate::autoruns::service_name(&row.key).unwrap_or(&row.key), start, delayed) {
                    Ok(()) => reload(),
                    Err(error) => warn(&error),
                }
            }
        }
        T_SERVICE_DELETE if row.section == SECTION_SERVICES => {
            let name = row.cells.first().cloned().unwrap_or_default();
            let question = format!(
                "Excluir o serviço \"{name}\" ({})?\n\nEle some do Windows de vez — não há lixeira nem desfazer; só reinstalando o programa dono dele. Se o serviço for do sistema, o Windows pode deixar de funcionar direito.",
                row.key
            );
            if confirm(&question) {
                match crate::actions::service_delete(&row.key) {
                    Ok(()) => reload(),
                    Err(error) => warn(&error),
                }
            }
        }
        T_TCP_CLOSE if row.section == SECTION_CONNECTIONS && crate::connections::is_socket(&row.key) => {
            let cell = |i: usize| row.cells.get(i).map_or("", String::as_str);
            let port = |i: usize| cell(i).parse::<u16>().unwrap_or(0);
            match crate::actions::close_tcp(cell(3), port(4), cell(5), port(6)) {
                Ok(()) => reload(),
                Err(error) => warn(&error),
            }
        }
        T_KILL_USERS if row.section == SECTION_MODULES => {
            let module = row.cells.first().cloned().unwrap_or_default();
            let own = std::process::id();
            let live: Vec<(u32, i64, String)> =
                with_app(|app| app.metrics.procs.values().filter(|p| p.ended.is_none() && p.pid != own).map(|p| (p.pid, p.create, p.name.clone())).collect())
                    .unwrap_or_default();
            let users: Vec<(u32, i64, String)> = live
                .into_iter()
                .filter(|(pid, ..)| process::modules(*pid).is_ok_and(|list| list.iter().any(|m| m.path.to_lowercase() == row.key)))
                .collect();
            let critical: Vec<&str> = users.iter().filter(|(pid, ..)| crate::procinfo::critical(*pid) == Some(true)).map(|(_, _, name)| name.as_str()).collect();
            // Biblioteca que quase tudo carrega: finalizar todos derrubaria o sistema.
            if !critical.is_empty() {
                warn(&format!("{module} está carregado em processos essenciais para o Windows ({}): finalizar todos derrubaria o computador.\n\nFinalize um a um, pelos submenus de processo.", critical.join(", ")));
            } else if users.len() > 16 {
                warn(&format!(
                    "{module} está carregado em {} processos: é uma biblioteca de uso geral, e finalizar todos derrubaria o Windows.\n\nFinalize um a um, pelos submenus de processo.",
                    users.len()
                ));
            } else if users.is_empty() {
                warn(&format!("Nenhum processo que o programa consegue consultar carrega {module} agora."));
            } else {
                let names: Vec<String> = users.iter().map(|(pid, _, name)| format!("{name} (PID {pid})")).collect();
                let question = format!(
                    "Finalizar os {} processos que carregam {module}?\n\n{}\n\nO que não foi salvo neles se perde.",
                    users.len(),
                    names.join("\n")
                );
                if confirm(&question) {
                    let failed: Vec<String> = users
                        .iter()
                        .filter_map(|(pid, create, name)| process::terminate(*pid, *create).err().map(|e| format!("{name} (PID {pid}): {}", e.message())))
                        .collect();
                    if !failed.is_empty() {
                        warn(&format!("Não foi possível finalizar:\n\n{}", failed.join("\n")));
                    }
                    reload();
                }
            }
        }
        T_WAKER if row.section == sections::INFORMATION => {
            if let Some((name, allowed)) = crate::awake::waker(&row.key, &row.cells) {
                if let Err(error) = crate::awake::allow(name, !allowed) {
                    warn(&format!("Não foi possível mudar \"{name}\".\n\n{error}"));
                }
                crate::information::invalidate();
                reload();
            }
        }
        T_USAGE_PERIODS if row.section == sections::USAGE => {
            if let Some(name) = crate::usage::name_of(&row.key).map(str::to_string) {
                let processors = with_app(|app| app.metrics.core_hist.len()).unwrap_or(1);
                let title = format!("Uso de {name}");
                let note = "Só aparecem as horas, os dias e os meses em que ele ficou entre os que mais usaram alguma coisa. O uso do disco é a parte dele no tempo em que o disco esteve ocupado.";
                crate::sheet::open(hwnd, &title, note, &crate::usage::BY_PERIOD, std::sync::Arc::new(move || crate::usage::of_program(&name, processors)));
            }
        }
        T_USAGE_CLEAR if row.section == sections::USAGE => {
            if confirm("Limpar o que foi guardado?\n\nO uso de cada programa nas últimas horas, nos últimos dias e nos últimos meses se perde.") {
                crate::usage::clear();
                reload();
            }
        }
        T_HISTORY_CLEAR if row.section == SECTION_HISTORY => {
            with_app(|app| app.metrics.history.clear());
            crate::journal::clear();
            reload();
        }
        T_COPY_PATH if !row.file.is_empty() => {
            let _ = process::copy_text(hwnd, &row.file);
        }
        T_STOP if row.section == SECTION_DRIVERS
            && !confirm(&format!(
                "Parar o driver \"{}\"?\n\nO aparelho ou a função que depende dele para de funcionar na hora, e o Windows pode travar.",
                row.cells.first().map_or("", String::as_str)
            )) => {}
        T_START | T_STOP | T_RESTART if matches!(row.section, SECTION_SERVICES | SECTION_DRIVERS) => {
            let action = match command {
                T_START => ServiceAction::Start,
                T_STOP => ServiceAction::Stop,
                _ => ServiceAction::Restart,
            };
            let (target, name) = (hwnd.0 as isize, row.key.clone());
            std::thread::spawn(move || {
                let error = sections::control_service(&name, action).err().unwrap_or_default();
                let result = Box::into_raw(Box::new(error));
                // SAFETY: como em `refresh_table`.
                unsafe {
                    if PostMessageW(Some(HWND(target as *mut c_void)), WM_SECTION_DONE, WPARAM(0), LPARAM(result as isize)).is_err() {
                        drop(Box::from_raw(result));
                    }
                }
            });
        }
        T_ENABLE | T_DISABLE if row.section == SECTION_AUTORUNS => {
            match crate::autoruns::set(&row.key, command == T_ENABLE) {
                Ok(()) => reload(),
                Err(error) => warn(&error),
            }
        }
        T_AUTORUN_RUN if row.section == SECTION_AUTORUNS => {
            let (name, command_line) = (row.cells.first().cloned().unwrap_or_default(), row.cells.get(crate::autoruns::CELL_COMMAND).cloned().unwrap_or_default());
            match crate::autoruns::run(&row.key, &command_line) {
                Ok(()) => reload(),
                Err(error) => warn(&format!("Não foi possível executar \"{name}\".\n\n{error}")),
            }
        }
        T_AUTORUN_DELAY if row.section == SECTION_AUTORUNS => {
            if crate::autoruns::newitem::delayable(&row.key, &row.cells) {
                let cell = |column: usize| row.cells.get(column).map_or("", String::as_str);
                crate::autoruns::newitem::delay(hwnd, &row.key, cell(crate::autoruns::CELL_COMMAND), cell(0));
            }
        }
        T_AUTORUN_DELETE if row.section == SECTION_AUTORUNS => {
            use crate::autoruns::Origin;
            let name = row.cells.first().cloned().unwrap_or_default();
            let question = match crate::autoruns::origin(&row.key) {
                Origin::Task => format!("Excluir a tarefa agendada \"{name}\"?\n\nNão há como desfazer. Para só impedir que rode, use Desativar."),
                Origin::Folder => format!("Tirar \"{name}\" da pasta Inicializar?\n\nO atalho vai para a Lixeira."),
                Origin::Registry => format!(
                    "Excluir \"{name}\" da inicialização?\n\n{}\n\nO programa continua instalado, mas a entrada não volta sozinha. Para só impedir que rode, use Desativar.",
                    row.cells.get(crate::autoruns::CELL_COMMAND).map_or("", String::as_str)
                ),
                Origin::Extension | Origin::Fixed | Origin::Store | Origin::Service => return,
            };
            if confirm(&question) {
                match crate::autoruns::delete(&row.key) {
                    Ok(()) => reload(),
                    Err(error) => warn(&error),
                }
            }
        }
        T_REGEDIT if matches!(row.section, SECTION_AUTORUNS | SECTION_UNINSTALLERS) => {
            let path = if row.section == SECTION_AUTORUNS { crate::autoruns::registry_path(&row.key) } else { crate::programs::registry_path(&row.key) };
            if let Some(Err(error)) = path.map(|path| crate::actions::regedit_jump(&path)) {
                warn(&error);
            }
        }
        T_UNINSTALL_FOLDER if row.section == SECTION_UNINSTALLERS => {
            let folder = crate::person::expand(row.cells.get(crate::programs::CELL_FOLDER).map_or("", String::as_str));
            if let Err(error) = crate::actions::open_path(folder.trim().trim_matches('"')) {
                warn(&error);
            }
        }
        T_UNINSTALL_MODIFY if row.section == SECTION_UNINSTALLERS => {
            let (product, modify) = (row.cells.first().cloned().unwrap_or_default(), crate::programs::value(&row.key, "ModifyPath"));
            if !modify.is_empty() && confirm(&format!("Abrir o instalador de \"{product}\" para modificar ou reparar?\n\n{modify}")) {
                if let Err(error) = sections::launch(&modify) {
                    warn(&error);
                }
            }
        }
        T_UNINSTALL_REMOVE if row.section == SECTION_UNINSTALLERS => {
            let product = row.cells.first().cloned().unwrap_or_default();
            let question = format!(
                "Remover \"{product}\" da lista de programas instalados?\n\nO programa NÃO é desinstalado: só some da lista, e sem a entrada o Windows não sabe mais desinstalá-lo. Use para o que sobrou de um programa que já não existe."
            );
            if confirm(&question) {
                match crate::programs::remove(&row.key) {
                    Ok(()) => reload(),
                    Err(error) => warn(&error),
                }
            }
        }
        T_OPEN if row.section == SECTION_COMPARISON && row.key == "back" => set_page(SECTION_IMAGES),
        T_IMAGE_MARK if row.section == SECTION_IMAGES && row.key != "creating" => {
            crate::extras::mark_image(&row.key);
            reload();
        }
        T_IMAGE_COMPARE if row.section == SECTION_IMAGES && row.key != "creating" => {
            if crate::extras::compare_images(&row.key) {
                set_page(SECTION_COMPARISON);
            } else {
                warn("Marque antes a outra imagem (botão direito ▸ Marcar para comparação).");
            }
        }
        T_IMAGE_NOW if row.section == SECTION_IMAGES && row.key != "creating" => {
            let window = hwnd.0 as isize;
            let ready = move || {
                let _ = unsafe { PostMessageW(Some(HWND(window as *mut c_void)), WM_COMMAND, WPARAM(T_IMAGE_PRESENT), LPARAM(0)) };
            };
            match crate::extras::compare_now(&row.key, ready) {
                Ok(()) => reload(),
                Err(error) => warn(&error),
            }
        }
        T_IMAGE_DELETE if row.section == SECTION_IMAGES && row.key != "creating" => {
            let name = row.cells.first().cloned().unwrap_or_default();
            if confirm(&format!("Excluir a imagem \"{name}\"?\n\nO arquivo é apagado do disco.")) {
                match crate::extras::delete_image(&row.key) {
                    Ok(()) => reload(),
                    Err(error) => warn(&error),
                }
            }
        }
        T_WMI_QUERY => crate::wmiquery::open(hwnd),
        T_OPEN if row.section == SECTION_WMI && row.key == crate::extras::QUERY => crate::wmiquery::open(hwnd),
        T_OPEN if row.section == SECTION_WMI => {
            if crate::extras::wmi_open(&row.key) {
                navigate();
            }
        }
        T_CLOSE_HANDLE if row.section == SECTION_FILES => {
            let cell = |column: usize| row.cells.get(column).map_or("", String::as_str);
            if crate::openfiles::release(hwnd, &row.key, cell(0), cell(crate::openfiles::PATH)) {
                reload();
            }
        }
        T_UNINSTALL if row.section == SECTION_UNINSTALLERS && row.cells.get(crate::programs::CELL_COMMAND).is_some_and(|text| !text.is_empty()) => {
            let (product, uninstaller) = (row.cells.first().cloned().unwrap_or_default(), row.cells.get(crate::programs::CELL_COMMAND).cloned().unwrap_or_default());
            if confirm(&format!("Executar o desinstalador de \"{product}\"?\n\n{uninstaller}")) {
                if let Err(error) = sections::launch(&uninstaller) {
                    warn(&error);
                }
            }
        }
        T_CONNECT if row.section == SECTION_USERS => {
            crate::message::open_connect(hwnd, row.key.parse().unwrap_or(u32::MAX), row.cells.first().map_or("", String::as_str));
        }
        T_MESSAGE if row.section == SECTION_USERS => {
            crate::message::open(hwnd, row.key.parse().unwrap_or(u32::MAX), row.cells.first().map_or("", String::as_str));
        }
        T_SHADOW_VIEW | T_SHADOW_CONTROL if row.section == SECTION_USERS => {
            let control = command == T_SHADOW_CONTROL;
            let (user, session) = (row.cells.first().cloned().unwrap_or_default(), row.key.parse().unwrap_or(u32::MAX));
            let question = format!(
                "{} a sessão de {user} (sessão {session})?\n\nO Windows pede a permissão do usuário na tela dele. Só funciona nas edições com Área de Trabalho Remota e com a sessão ativa.",
                if control { "Controlar" } else { "Ver" }
            );
            if session != sections::current_session() && confirm(&question) {
                if let Err(error) = sections::shadow_session(session, control) {
                    warn(&error);
                }
            }
        }
        T_PROFILE_SIZE if row.section == SECTION_USERS => {
            crate::accounts::measure(&crate::accounts::profile_folder(&row.key, &row.cells));
            reload();
        }
        T_PROFILE_SIZE if row.section == SECTION_UNINSTALLERS => {
            let folder = crate::programs::measurable(&row.key, &row.cells);
            if !folder.is_empty() {
                crate::accounts::measure(&folder);
            }
        }
        T_LOCK if row.section == SECTION_USERS => unsafe {
            if row.key.parse::<u32>().is_ok_and(|session| session == sections::current_session()) {
                let _ = windows::Win32::System::Shutdown::LockWorkStation();
            }
        },
        T_USER_ACCOUNTS if row.section == SECTION_USERS => {
            if let Err(error) = crate::actions::open_path("netplwiz.exe") {
                warn(&error);
            }
        }
        T_DISCONNECT | T_LOGOFF if row.section == SECTION_USERS => {
            let logoff = command == T_LOGOFF;
            let user = row.cells.first().cloned().unwrap_or_default();
            let question = if logoff {
                format!("Fazer logoff de {user}?\n\nOs programas abertos nessa sessão serão fechados e o que não foi salvo se perde.")
            } else {
                format!("Desconectar a sessão de {user}?\n\nOs programas continuam abertos; a tela volta para o logon.")
            };
            if confirm(&question) {
                match sections::end_session(row.key.parse().unwrap_or(u32::MAX), logoff) {
                    Ok(()) => reload(),
                    Err(error) => warn(&error),
                }
            }
        }
        c if (T_TOOL..T_TOOL + 32).contains(&c) => {
            let tools = with_app(|app| crate::tools::load(&app.store)).unwrap_or_default();
            if let Some(tool) = tools.get(c - T_TOOL) {
                let name = if row.file.is_empty() { row.cells.first().map_or("", String::as_str) } else { row.file.rsplit('\\').next().unwrap_or("") };
                let subject = crate::tools::Subject { pid: pid_of(&row), name, path: &row.file };
                if let Err(error) = crate::tools::run(tool, &subject) {
                    warn(&format!("Não foi possível executar \"{}\".\n\n{}", tool.name, error.message()));
                }
            }
        }
        T_EXPLORE if !row.file.is_empty() => process::explore(&row.file),
        T_PROPERTIES if !row.file.is_empty() => process::properties(hwnd, &row.file),
        T_WHO if !row.file.is_empty() => crate::openfiles::who::open(Some(hwnd), &row.file),
        T_HOLDER_ASK | T_HOLDER_END | T_HOLDERS_END if row.section == SECTION_FILES => {
            let mut holders = crate::openfiles::holders(&row.cells);
            if command != T_HOLDERS_END {
                holders.truncate(1);
            }
            let path = row.cells.get(crate::openfiles::PATH).cloned().unwrap_or_default();
            if if command == T_HOLDER_ASK { crate::openfiles::ask_to_close(hwnd, &holders) } else { crate::openfiles::end(hwnd, &path, &holders) } {
                reload();
            }
        }
        T_WEB => process::web_search(sections::plain(row.cells.first().map_or("", String::as_str))),
        T_COPY => {
            let _ = process::copy_text(hwnd, &row.cells.iter().zip(SECTIONS[row.section].columns).map(|(cell, c)| c.show(cell)).collect::<Vec<_>>().join("\t"));
        }
        _ => {}
    }
}

/// Abre a seção Processos com o processo selecionado.
pub(super) fn go_to_process(pid: u32) {
    if pid == 0 {
        return;
    }
    set_page(sections::PROCESSES);
    with_app(|app| {
        app.window.as_mut().map(|w| {
            // Abre os pais recolhidos, para a linha existir na árvore.
            let mut parent = app.metrics.procs.get(&pid).map(|p| p.parent);
            for _ in 0..64 {
                let Some(id) = parent else { break };
                w.collapsed.remove(&id);
                parent = app.metrics.procs.get(&id).map(|p| p.parent).filter(|next| *next != id);
            }
            w.selected = Some(pid);
            w.selected_index = None;
        })
    });
    refresh_now();
    if let Some(Some((list, Some(index)))) = with_app(|app| app.window.as_ref().map(|w| (w.list, w.selected_index))) {
        unsafe {
            send(list, LVM_ENSUREVISIBLE, index, 0);
            let _ = SetFocus(Some(list));
        }
    }
}

/// Chegou o resultado de uma leitura feita noutra thread.
pub(super) fn on_section_data(lparam: LPARAM) {
    // SAFETY: a mensagem só é postada por `refresh_table`, com uma caixa deste tipo.
    let (generation, data) = *unsafe { Box::from_raw(lparam.0 as *mut (u32, sections::Data)) };
    let sync = with_app(|app| {
        let window = app.window.as_mut()?;
        if window.table.generation != generation {
            return None; // o usuário já trocou de seção
        }
        window.table.loading = false;
        let linger = std::time::Duration::from_millis(crate::metrics::linger_ms());
        window.table.dirty |= window.table.install(data, std::time::Instant::now(), linger);
        Some(window.refresh(&app.metrics))
    });
    if let Some(Some(sync)) = sync {
        apply(sync);
    }
}

/// Uma ação lenta (iniciar ou parar serviço) terminou.
pub(super) fn on_section_done(hwnd: HWND, lparam: LPARAM) {
    // SAFETY: a mensagem só é postada por `run`, com uma caixa deste tipo.
    let error = *unsafe { Box::from_raw(lparam.0 as *mut String) };
    reload();
    if let Some(notice) = error.strip_prefix('\u{1}') {
        unsafe {
            MessageBoxW(Some(hwnd), PCWSTR(localized(notice).as_ptr()), w!("Explore your System"), MB_OK | windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION);
        }
    } else if !error.is_empty() {
        unsafe {
            MessageBoxW(Some(hwnd), PCWSTR(localized(&error).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONERROR);
        }
    }
}
