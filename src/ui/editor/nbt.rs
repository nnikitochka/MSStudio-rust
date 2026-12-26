//! Дерево тегов NBT только для чтения; видимые строки не материализуют массивы.
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

use eframe::egui::{
    self, Align, Align2, Event, FontId, Id, Layout, Rect, ScrollArea, Sense, Stroke, StrokeKind,
    TextEdit, Ui, pos2, vec2,
};
use msstudio::nbt::{NbtDocument, NodeId, TagKind};

use crate::{
    localization::Key,
    presentation::{Action, EditorNbt},
    theme::{Palette, metrics},
    workspace::FileId,
};

use super::super::{
    Studio,
    icons::{Icon, glyph},
    scroll::{self, IslandScrollArea},
    widgets::{color, section},
};

const ARRAY_PAGE: u32 = 128;
const ROW_HEIGHT: f32 = metrics::TREE_ROW_HEIGHT;
const PREVIEW_CHARS: usize = 180;
type Owner = (u64, FileId);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Row {
    Tag(NodeId),
    Element(NodeId, u32),
    Pager(NodeId),
}

impl Row {
    fn node(self) -> NodeId {
        match self {
            Self::Tag(id) | Self::Element(id, _) | Self::Pager(id) => id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Column {
    Name,
    Value,
}

#[derive(Clone, Copy)]
struct ArrayPage {
    start: u32,
    count: u32,
    total: u32,
}

impl ArrayPage {
    fn new(total: u32, requested: u32) -> Self {
        let last = total.saturating_sub(1) / ARRAY_PAGE;
        let start = requested.min(last) * ARRAY_PAGE;
        Self {
            start,
            count: (total - start).min(ARRAY_PAGE),
            total,
        }
    }
    fn pager(self) -> bool {
        self.total > ARRAY_PAGE
    }
    fn rows(self) -> usize {
        self.count as usize + usize::from(self.pager())
    }
}

#[derive(Clone, Copy)]
struct Block {
    first: usize,
    node: NodeId,
    depth: u8,
    array: Option<ArrayPage>,
}

/// Один блок на видимый тег. Строки элементов массива вычисляются по индексу,
/// включая виртуальный переход между порциями; значения не копируются.
#[derive(Default)]
struct Projection {
    blocks: Vec<Block>,
    count: usize,
}

impl Projection {
    fn build(doc: &NbtDocument, expanded: &HashSet<NodeId>, pages: &HashMap<NodeId, u32>) -> Self {
        fn visit(
            projection: &mut Projection,
            doc: &NbtDocument,
            expanded: &HashSet<NodeId>,
            pages: &HashMap<NodeId, u32>,
            id: NodeId,
            depth: u8,
        ) {
            let Some(node) = doc.node(id) else { return };
            let open = expanded.contains(&id);
            let array = (open && node.kind.is_array())
                .then(|| ArrayPage::new(node.child_count, pages.get(&id).copied().unwrap_or(0)));
            projection.blocks.push(Block {
                first: projection.count,
                node: id,
                depth,
                array,
            });
            projection.count += 1 + array.map_or(0, ArrayPage::rows);
            if open && matches!(node.kind, TagKind::Compound | TagKind::List) {
                for child in doc.children(id) {
                    visit(projection, doc, expanded, pages, child, depth + 1);
                }
            }
        }
        let mut projection = Self::default();
        visit(&mut projection, doc, expanded, pages, doc.root(), 0);
        projection
    }

    fn row(&self, index: usize) -> Option<(Row, u8)> {
        if index >= self.count {
            return None;
        }
        let block = self.blocks[self.blocks.partition_point(|b| b.first <= index) - 1];
        let local = index - block.first;
        if local == 0 {
            return Some((Row::Tag(block.node), block.depth));
        }
        let page = block.array?;
        let depth = block.depth + 1;
        if page.pager() && local == 1 {
            return Some((Row::Pager(block.node), depth));
        }
        Some((
            Row::Element(
                block.node,
                page.start + (local - 1 - usize::from(page.pager())) as u32,
            ),
            depth,
        ))
    }

    fn index(&self, row: Row) -> Option<usize> {
        let block = &self.blocks[self
            .blocks
            .binary_search_by_key(&row.node(), |block| block.node)
            .ok()?];
        match row {
            Row::Tag(_) => Some(block.first),
            Row::Pager(_) => block
                .array
                .filter(|page| page.pager())
                .map(|_| block.first + 1),
            Row::Element(_, index) => {
                let page = block.array?;
                (index >= page.start && index < page.start + page.count).then(|| {
                    block.first + 1 + usize::from(page.pager()) + (index - page.start) as usize
                })
            }
        }
    }
}

#[derive(Clone)]
struct Search {
    ids: Arc<[NodeId]>,
    selected: usize,
    limited: bool,
}

#[derive(Clone)]
struct State {
    owner: Owner,
    source: Weak<NbtDocument>,
    expanded: Arc<HashSet<NodeId>>,
    pages: Arc<HashMap<NodeId, u32>>,
    rows: Arc<Projection>,
    selected: (Row, Column),
    query: String,
    search: Option<Search>,
    reveal: Option<Row>,
}

impl State {
    fn key() -> Id {
        Id::unique("active-nbt-tree")
    }

    fn new(model: &EditorNbt, doc: &Arc<NbtDocument>) -> Self {
        let expanded = HashSet::from([doc.root()]);
        let pages = HashMap::new();
        let rows = Arc::new(Projection::build(doc, &expanded, &pages));
        Self {
            owner: (model.epoch, model.id),
            source: Arc::downgrade(doc),
            expanded: Arc::new(expanded),
            pages: Arc::new(pages),
            rows,
            selected: (Row::Tag(doc.root()), Column::Name),
            query: String::new(),
            search: None,
            reveal: None,
        }
    }

    fn matches(&self, model: &EditorNbt) -> bool {
        self.owner == (model.epoch, model.id)
            && model
                .data
                .as_ref()
                .is_some_and(|doc| self.source.ptr_eq(&Arc::downgrade(doc)))
    }

    fn rebuild(&mut self, doc: &NbtDocument) {
        self.rows = Arc::new(Projection::build(doc, &self.expanded, &self.pages));
        if self.rows.index(self.selected.0).is_none() {
            self.selected = (Row::Tag(doc.root()), Column::Name);
        }
    }

    fn toggle(&mut self, doc: &NbtDocument, id: NodeId) {
        if doc.node(id).is_none_or(|node| node.child_count == 0) {
            return;
        }
        let expanded = Arc::make_mut(&mut self.expanded);
        if !expanded.remove(&id) {
            expanded.insert(id);
        }
        self.selected = (Row::Tag(id), Column::Name);
        self.rebuild(doc);
    }

    fn array_step(&mut self, doc: &NbtDocument, id: NodeId, next: bool) {
        let Some(node) = doc.node(id).filter(|node| node.kind.is_array()) else {
            return;
        };
        let page = self.pages.get(&id).copied().unwrap_or(0);
        let page = if next {
            page.saturating_add(1)
        } else {
            page.saturating_sub(1)
        };
        let page = ArrayPage::new(node.child_count, page).start / ARRAY_PAGE;
        Arc::make_mut(&mut self.pages).insert(id, page);
        self.selected = (Row::Tag(id), Column::Name);
        self.rebuild(doc);
        self.reveal = Some(Row::Pager(id));
    }

    fn choose(&mut self, doc: &NbtDocument, row: Row) {
        let column = match row {
            Row::Element(..) => Column::Value,
            Row::Tag(id)
                if doc.node(id).is_some_and(|node| {
                    !node.kind.is_array() && !matches!(node.kind, TagKind::Compound | TagKind::List)
                }) =>
            {
                Column::Value
            }
            _ => Column::Name,
        };
        self.selected = (row, column);
        self.reveal = Some(row);
    }

    fn navigate(&mut self, doc: &NbtDocument, key: egui::Key) {
        let row = self.selected.0;
        let id = row.node();
        let Some(index) = self.rows.index(row) else {
            return;
        };
        match key {
            egui::Key::ArrowUp | egui::Key::ArrowDown => {
                let direction = if key == egui::Key::ArrowUp { -1 } else { 1 };
                let mut next = index.saturating_add_signed(direction);
                while next < self.rows.count && next != index {
                    if let Some((candidate, _)) = self.rows.row(next)
                        && !matches!(candidate, Row::Pager(_))
                    {
                        self.choose(doc, candidate);
                        break;
                    }
                    let moved = next.saturating_add_signed(direction);
                    if moved == next {
                        break;
                    }
                    next = moved;
                }
            }
            egui::Key::ArrowLeft => {
                if matches!(row, Row::Tag(_)) && self.expanded.contains(&id) {
                    self.toggle(doc, id);
                } else if let Some(parent) = match row {
                    Row::Element(..) => Some(id),
                    _ => doc.node(id).and_then(|node| node.parent),
                } {
                    self.choose(doc, Row::Tag(parent));
                }
            }
            egui::Key::ArrowRight
                if matches!(row, Row::Tag(_))
                    && doc.node(id).is_some_and(|node| node.child_count > 0) =>
            {
                if !self.expanded.contains(&id) {
                    self.toggle(doc, id);
                } else {
                    let next = index + 1;
                    let candidate = self
                        .rows
                        .row(next)
                        .filter(|(row, _)| !matches!(row, Row::Pager(_)))
                        .or_else(|| self.rows.row(next + 1));
                    if let Some((child, _)) = candidate {
                        self.choose(doc, child);
                    }
                }
            }
            _ => {}
        }
    }

    fn reveal_tag(&mut self, doc: &NbtDocument, id: NodeId) {
        let mut parent = doc.node(id).and_then(|node| node.parent);
        let expanded = Arc::make_mut(&mut self.expanded);
        while let Some(id) = parent {
            expanded.insert(id);
            parent = doc.node(id).and_then(|node| node.parent);
        }
        self.rebuild(doc);
        self.choose(doc, Row::Tag(id));
    }

    fn submit_search(&mut self, doc: &NbtDocument) -> bool {
        if self.query.is_empty() {
            self.search = None;
            return false;
        }
        let results = doc.search(&self.query);
        let first = results.ids.first().copied();
        self.search = Some(Search {
            ids: results.ids.into(),
            selected: 0,
            limited: results.limited,
        });
        if let Some(first) = first {
            self.reveal_tag(doc, first);
            true
        } else {
            false
        }
    }

    fn search_step(&mut self, doc: &NbtDocument, next: bool) -> bool {
        let Some(search) = self.search.as_mut().filter(|search| !search.ids.is_empty()) else {
            return false;
        };
        let len = search.ids.len();
        search.selected = if next {
            (search.selected + 1) % len
        } else {
            (search.selected + len - 1) % len
        };
        let id = search.ids[search.selected];
        self.reveal_tag(doc, id);
        true
    }
}

/// При уходе с вкладки освобождаем геометрию, поисковые результаты и прокрутку.
/// Weak не удерживает декодированный снимок за владельцем workspace.
pub(super) fn retain(ctx: &egui::Context, model: Option<&EditorNbt>) {
    ctx.data_mut(|data| {
        let Some(state) = data.get_temp::<State>(State::key()) else {
            return;
        };
        if model.is_none_or(|model| !state.matches(model)) {
            data.remove::<State>(State::key());
            data.remove::<egui::scroll_area::State>(scroll::state_id("nbt-tree", state.owner));
            data.remove::<egui::text_edit::TextEditState>(Id::unique(("nbt-search", state.owner)));
        }
    });
}

/// Управляющие символы не меняют геометрию строки и не интерпретируются.
/// Полное значение остаётся доступно через копирование выбранной ячейки.
fn preview(value: &str, truncated: bool) -> String {
    let mut label = String::new();
    let mut chars = value.chars();
    for c in chars.by_ref().take(PREVIEW_CHARS) {
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        {
            label.extend(c.escape_default());
        } else {
            label.push(c);
        }
    }
    if truncated || chars.next().is_some() {
        label.push('…');
    }
    label
}

fn copy_text(doc: &NbtDocument, row: Row, column: Column) -> Option<String> {
    match (row, column) {
        (Row::Tag(id), Column::Name) => doc.name(id).map(|name| name.into_owned()),
        (Row::Tag(id), Column::Value) => doc.value(id).map(|value| value.into_owned()),
        (Row::Element(id, index), Column::Value) => {
            doc.array_value(id, index).map(|value| value.to_string())
        }
        _ => None,
    }
}

fn type_label(kind: TagKind, list_type: Option<TagKind>) -> String {
    match list_type {
        Some(kind) => format!("List<{}>", kind.label()),
        None => kind.label().to_owned(),
    }
}

fn array_kind(kind: TagKind) -> TagKind {
    match kind {
        TagKind::ByteArray => TagKind::Byte,
        TagKind::IntArray => TagKind::Int,
        TagKind::LongArray => TagKind::Long,
        _ => kind,
    }
}

fn tag_icon(painter: &egui::Painter, center: egui::Pos2, kind: TagKind, palette: &Palette) {
    use TagKind::*;
    if kind == Compound {
        glyph(painter, Icon::Cube, center, 16., palette.tree.folder_fill);
        return;
    }
    let (label, tint) = match kind {
        Byte => ("B", palette.editor.number),
        Short => ("S", palette.editor.number),
        Int => ("I", palette.editor.number),
        Long => ("L", palette.editor.number),
        Float => ("F", palette.editor.number),
        Double => ("D", palette.editor.number),
        String => ("T", palette.editor.string),
        List => ("≡", palette.accent),
        ByteArray | IntArray | LongArray => ("[]", palette.accent),
        _ => ("·", palette.muted),
    };
    painter.rect_stroke(
        Rect::from_center_size(center, vec2(14., 14.)),
        3.,
        Stroke::new(1., color(tint)),
        StrokeKind::Inside,
    );
    painter.text(
        center,
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(9.),
        color(tint),
    );
}

struct Columns {
    name: Rect,
    kind: Rect,
    value: Rect,
}
impl Columns {
    fn new(row: Rect) -> Self {
        let left = row.left() + 8.;
        let right = (row.right() - 10.).max(left);
        let width = right - left;
        let name_end = left + width * 0.46;
        let type_end = (name_end + (width * 0.24).min(124.)).min(right);
        Self {
            name: row.with_min_x(left).with_max_x(name_end),
            kind: row.with_min_x(name_end).with_max_x(type_end),
            value: row.with_min_x(type_end).with_max_x(right),
        }
    }
}

fn clipped(painter: &egui::Painter, rect: Rect, label: &str, tint: u32, mono: bool) {
    if rect.is_positive() {
        painter
            .with_clip_rect(rect.intersect(painter.clip_rect()))
            .text(
                rect.left_center() + vec2(2., 0.),
                Align2::LEFT_CENTER,
                label,
                if mono {
                    FontId::monospace(metrics::BODY_SIZE)
                } else {
                    FontId::proportional(metrics::BODY_SIZE)
                },
                color(tint),
            );
    }
}

#[derive(Clone, Copy)]
enum Command {
    Toggle(NodeId),
    ArrayPage(NodeId, bool),
    Select(Row, Column),
}

impl Studio {
    pub(super) fn nbt_view(
        &self,
        ui: &mut Ui,
        body: Rect,
        model: &EditorNbt,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) {
        let t = self.localization;
        let mut child = section(ui, "nbt-view", body, Layout::top_down(Align::Min));
        let Some(doc) = model.data.as_ref() else {
            child.add_space((body.height() * 0.5 - 24.).max(0.));
            child.vertical_centered(|ui| {
                ui.weak(t.text(model.notice));
            });
            return;
        };
        let owner = Id::unique(("nbt-tree-owner", model.epoch, model.id));
        let search_id = Id::unique(("nbt-search", (model.epoch, model.id)));
        child.interact(body, owner, Sense::focusable_noninteractive());
        let mut state = child
            .ctx()
            .data(|data| data.get_temp::<State>(State::key()))
            .filter(|state| state.matches(model))
            .unwrap_or_else(|| State::new(model, doc));
        let enabled = child.is_enabled()
            && !super::surface::loses_input_owner(actions, model.id, true)
            && child.input(|input| {
                input.focused
                    && input.viewport().visible() != Some(false)
                    && !input.viewport().minimized.unwrap_or(false)
            });
        if enabled
            && editor_active
            && !egui::Popup::is_any_open(child.ctx())
            && child
                .ctx()
                .memory(|m| m.focused().is_none_or(|id| id == owner || id == search_id))
            && child.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
        {
            child.ctx().memory_mut(|m| m.request_focus(search_id));
        }
        child.add_space(4.);
        let mut search_activated = false;
        child.horizontal(|ui| {
            ui.add_space(8.);
            let response = ui.add(TextEdit::singleline(&mut state.query)
                .id(search_id)
                .hint_text(t.text(Key::NbtSearch))
                .char_limit(256)
                .desired_width((ui.available_width() - 126.).max(60.)))
                .on_hover_text(t.text(Key::NbtSearchScope));
            if enabled && response.clicked() {
                actions.push(Action::FocusEditor);
            }
            if enabled && response.changed() {
                state.search = None;
            }
            let enter = enabled && editor_active && ui.ctx().current_pass_index() == 0
                && (response.has_focus() || response.lost_focus())
                && ui.input(|input| input.raw.events.iter().any(|event| matches!(event,
                    Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none())));
            if enter {
                search_activated = state.submit_search(doc);
                ui.memory_mut(|m| m.request_focus(if search_activated { owner } else { search_id }));
            }
            if let Some(search) = &state.search {
                let (selected, count, limited) = (search.selected, search.ids.len(), search.limited);
                if count == 0 {
                    ui.weak(t.text(Key::NbtSearchEmpty));
                } else {
                    if ui.add_enabled(enabled, egui::Button::new("‹")).clicked() {
                        search_activated = state.search_step(doc, false);
                        if search_activated {
                            ui.memory_mut(|m| m.request_focus(owner));
                            actions.push(Action::FocusEditor);
                        }
                    }
                    ui.weak(format!("{} / {}{}", selected + 1, count, if limited { "+" } else { "" }))
                        .on_hover_text(t.text(if limited { Key::NbtSearchLimited } else { Key::NbtSearchScope }));
                    if ui.add_enabled(enabled, egui::Button::new("›")).clicked() {
                        search_activated = state.search_step(doc, true);
                        if search_activated {
                            ui.memory_mut(|m| m.request_focus(owner));
                            actions.push(Action::FocusEditor);
                        }
                    }
                }
            }
        });
        child.horizontal(|ui| {
            ui.add_space(8.);
            ui.weak(format!(
                "{} · {} · {}",
                doc.compression().label(),
                t.text(Key::NbtNodes)
                    .replace("{n}", &doc.node_count().to_string()),
                t.text(Key::NbtDecodedSize)
                    .replace("{n}", &doc.decoded_len().to_string())
            ))
            .on_hover_text(t.text(Key::NbtReadOnly));
        });
        let (header, _) = child.allocate_exact_size(
            vec2(child.available_width().max(0.), ROW_HEIGHT),
            Sense::hover(),
        );
        let columns = Columns::new(header);
        for (rect, key) in [
            (columns.name, Key::NbtName),
            (columns.kind, Key::NbtType),
            (columns.value, Key::NbtValue),
        ] {
            clipped(
                child.painter(),
                rect,
                t.text(key),
                self.palette.muted,
                false,
            );
        }
        child.painter().line_segment(
            [header.left_bottom(), header.right_bottom()],
            Stroke::new(1., color(self.palette.header_divider)),
        );
        let view = child.available_rect_before_wrap();
        if !view.is_positive() {
            return;
        }
        let (mut tree, mut area) = scroll::section(
            &mut child,
            "nbt-tree",
            state.owner,
            view,
            Layout::top_down(Align::Min),
            ScrollArea::vertical()
                .content_margin(scroll::panel_bottom_margin())
                .auto_shrink([false, false]),
            None,
        );
        tree.spacing_mut().item_spacing.y = 0.;
        if let Some(target) = state.reveal.take().and_then(|row| state.rows.index(row)) {
            let offset = egui::scroll_area::State::load(
                tree.ctx(),
                scroll::state_id("nbt-tree", state.owner),
            )
            .map_or(0., |state| state.clamped_offset().y);
            let top = target as f32 * ROW_HEIGHT;
            if top < offset || top + ROW_HEIGHT > offset + view.height() {
                area = area.vertical_scroll_offset((top - view.height() * 0.4).max(0.));
            }
        }
        let rows = state.rows.clone();
        let mut command = None;
        let selected = state.selected;
        let mut copy = false;
        area.show_island_rows(&mut tree, ROW_HEIGHT, rows.count, |ui, visible| {
            ui.spacing_mut().item_spacing.y = 0.;
            for index in visible {
                let Some((row, depth)) = rows.row(index) else {
                    continue;
                };
                let Some(node) = doc.node(row.node()) else {
                    continue;
                };
                ui.push_id(row, |ui| {
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width().max(0.), ROW_HEIGHT),
                        Sense::click(),
                    );
                    let columns = Columns::new(rect);
                    let indent = (depth as f32 * metrics::TREE_INDENT)
                        .min((columns.name.width() - 42.).max(0.));
                    let x = columns.name.left() + indent;
                    if matches!(row, Row::Pager(_)) {
                        let page = ArrayPage::new(
                            node.child_count,
                            state.pages.get(&row.node()).copied().unwrap_or(0),
                        );
                        let prev = Rect::from_min_size(
                            pos2(x + 16., rect.top() + 1.),
                            vec2(24., ROW_HEIGHT - 2.),
                        );
                        let next = prev.translate(vec2(27., 0.));
                        for (button, next_page, available, hint) in [
                            (prev, false, page.start > 0, Key::NbtPreviousChunk),
                            (
                                next,
                                true,
                                page.start + page.count < page.total,
                                Key::NbtNextChunk,
                            ),
                        ] {
                            let response = ui.interact(
                                button,
                                ui.make_persistent_id(("array-page", next_page)),
                                if enabled && available {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                },
                            );
                            if response.hovered() && available {
                                ui.painter()
                                    .rect_filled(button, 4., color(self.palette.row_hover));
                            }
                            ui.painter().text(
                                button.center(),
                                Align2::CENTER_CENTER,
                                if next_page { "›" } else { "‹" },
                                FontId::proportional(17.),
                                color(if available {
                                    self.palette.primary
                                } else {
                                    self.palette.muted
                                }),
                            );
                            if response.clicked() && enabled && available {
                                command = Some(Command::ArrayPage(row.node(), next_page));
                                ui.memory_mut(|m| m.request_focus(owner));
                                actions.push(Action::FocusEditor);
                            }
                            response.on_hover_text(t.text(hint));
                        }
                        let label = t
                            .text(Key::NbtChunk)
                            .replace("{first}", &(page.start + 1).to_string())
                            .replace("{last}", &(page.start + page.count).to_string())
                            .replace("{total}", &page.total.to_string());
                        clipped(
                            ui.painter(),
                            rect.with_min_x(next.right() + 4.),
                            &label,
                            self.palette.muted,
                            false,
                        );
                        return;
                    }
                    if selected.0 == row || response.hovered() {
                        let tint = if selected.0 == row {
                            if editor_active {
                                self.palette.selection
                            } else {
                                self.palette.inactive_selection
                            }
                        } else {
                            self.palette.row_hover
                        };
                        ui.painter().rect_filled(
                            rect.shrink2(vec2(4., 1.)),
                            metrics::TREE_SELECTION_RADIUS,
                            color(tint),
                        );
                    }
                    let (name, kind, value, expandable) = match row {
                        Row::Tag(id) => {
                            let name = match doc.name_preview(id, PREVIEW_CHARS) {
                                Some((name, truncated)) if !name.is_empty() => {
                                    preview(name.as_ref(), truncated)
                                }
                                _ if id == doc.root() => t.text(Key::NbtRoot).to_owned(),
                                _ if node.list_index.is_some() => {
                                    format!("[{}]", node.list_index.unwrap_or(0))
                                }
                                _ => t.text(Key::NbtUnnamed).to_owned(),
                            };
                            let value = doc
                                .value_preview(id, PREVIEW_CHARS)
                                .map(|(value, truncated)| preview(value.as_ref(), truncated))
                                .unwrap_or_else(|| {
                                    t.text(Key::NbtCount)
                                        .replace("{n}", &node.child_count.to_string())
                                });
                            (
                                name,
                                type_label(node.kind, node.list_type),
                                value,
                                node.child_count > 0,
                            )
                        }
                        Row::Element(id, index) => (
                            format!("[{index}]"),
                            array_kind(node.kind).label().to_owned(),
                            doc.array_value(id, index)
                                .map_or_else(String::new, |value| value.to_string()),
                            false,
                        ),
                        Row::Pager(_) => unreachable!(),
                    };
                    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    if expandable {
                        glyph(
                            &painter,
                            if state.expanded.contains(&row.node()) {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            },
                            pos2(x + 7., rect.center().y),
                            14.,
                            self.palette.tree.disclosure,
                        );
                    }
                    let kind_icon = if matches!(row, Row::Element(..)) {
                        array_kind(node.kind)
                    } else {
                        node.kind
                    };
                    tag_icon(
                        &painter,
                        pos2(x + 23., rect.center().y),
                        kind_icon,
                        self.palette,
                    );
                    clipped(
                        &painter,
                        columns.name.with_min_x(x + 33.),
                        &name,
                        self.palette.primary,
                        false,
                    );
                    clipped(&painter, columns.kind, &kind, self.palette.muted, false);
                    let value_tint = if kind_icon == TagKind::String {
                        self.palette.editor.string
                    } else if expandable
                        || kind_icon.is_array()
                        || matches!(kind_icon, TagKind::List | TagKind::Compound)
                    {
                        self.palette.muted
                    } else {
                        self.palette.editor.number
                    };
                    clipped(&painter, columns.value, &value, value_tint, true);
                    if selected.0 == row {
                        let cell = if selected.1 == Column::Value {
                            columns.value
                        } else {
                            columns.name.with_min_x(x + 33.)
                        };
                        if cell.is_positive() {
                            painter.rect_stroke(
                                cell.shrink2(vec2(1., 3.)),
                                3.,
                                Stroke::new(1., color(self.palette.tab_border)),
                                StrokeKind::Inside,
                            );
                        }
                    }
                    if enabled && response.clicked() {
                        ui.memory_mut(|m| m.request_focus(owner));
                        actions.push(Action::FocusEditor);
                        let point = response.interact_pointer_pos().unwrap_or(rect.center());
                        command = Some(
                            if expandable && (point.x <= x + 15. || response.double_clicked()) {
                                Command::Toggle(row.node())
                            } else {
                                let column = if point.x >= columns.value.left()
                                    || matches!(row, Row::Element(..))
                                    || node.list_index.is_some()
                                        && !expandable
                                        && !node.kind.is_array()
                                        && !matches!(node.kind, TagKind::List | TagKind::Compound)
                                {
                                    Column::Value
                                } else {
                                    Column::Name
                                };
                                Command::Select(row, column)
                            },
                        );
                    }
                    if response.hovered() {
                        response
                            .clone()
                            .on_hover_text(format!("{name} · {kind}\n{value}"));
                    }
                    response.context_menu(|ui| {
                        for (column, key) in [
                            (Column::Name, Key::NbtCopyName),
                            (Column::Value, Key::NbtCopyValue),
                        ] {
                            let available = match (row, column) {
                                (Row::Tag(id), Column::Name) => doc.name_preview(id, 1).is_some(),
                                (Row::Tag(_), Column::Value) => {
                                    !matches!(node.kind, TagKind::Compound | TagKind::List)
                                        && !node.kind.is_array()
                                }
                                (Row::Element(..), Column::Value) => true,
                                _ => false,
                            };
                            if ui
                                .add_enabled(enabled && available, egui::Button::new(t.text(key)))
                                .clicked()
                            {
                                if let Some(text) = copy_text(doc, row, column) {
                                    ui.ctx().copy_text(text);
                                }
                                ui.close();
                            }
                        }
                    });
                });
            }
        });
        let mut navigation = None;
        if enabled
            && editor_active
            && !search_activated
            && !egui::Popup::is_any_open(child.ctx())
            && child.ctx().memory(|m| m.has_focus(owner))
        {
            child.memory_mut(|m| {
                m.set_focus_lock_filter(
                    owner,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
            child.input_mut(|input| input.events.retain(|event| {
                if matches!(event, Event::Copy) || matches!(event, Event::Key { key: egui::Key::C, pressed: true, modifiers, .. } if modifiers.command_only()) {
                    copy = true;
                    false
                } else if let Event::Key { key, pressed: true, modifiers, .. } = event
                    && modifiers.is_none() && matches!(key, egui::Key::ArrowLeft | egui::Key::ArrowRight | egui::Key::ArrowUp | egui::Key::ArrowDown) {
                    navigation = Some(*key);
                    false
                } else {
                    true
                }
            }));
            if navigation.is_some() {
                child.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            }
        }
        match command {
            Some(Command::Toggle(id)) => state.toggle(doc, id),
            Some(Command::ArrayPage(id, next)) => state.array_step(doc, id, next),
            Some(Command::Select(row, column)) => state.selected = (row, column),
            None => {}
        }
        if command.is_none()
            && let Some(key) = navigation
        {
            state.navigate(doc, key);
            child.ctx().request_repaint();
        }
        if copy
            && command.is_none()
            && navigation.is_none()
            && let Some(text) = copy_text(doc, state.selected.0, state.selected.1)
        {
            child.ctx().copy_text(text);
        }
        if child.is_enabled() {
            child
                .ctx()
                .data_mut(|data| data.insert_temp(State::key(), state));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> NbtDocument {
        // Compound с именованным IntArray и вложенным List<Compound>.
        let mut raw = vec![10, 0, 0, 11, 0, 1, b'a'];
        raw.extend(300_i32.to_be_bytes());
        for i in 0..300_i32 {
            raw.extend(i.to_be_bytes());
        }
        raw.extend([
            9, 0, 1, b'l', 10, 0, 0, 0, 1, 8, 0, 1, b's', 0, 3, b'a', b'b', b'c', 0, 0,
        ]);
        msstudio::nbt::decode(raw).unwrap()
    }

    #[test]
    fn sparse_arrays_only_project_current_page_and_nested_tags() {
        let doc = fixture();
        let ids = doc.children(doc.root()).collect::<Vec<_>>();
        let (array, list) = (ids[0], ids[1]);
        let collapsed = Projection::build(&doc, &HashSet::from([0]), &HashMap::new());
        assert_eq!(collapsed.count, 3);
        let expanded = HashSet::from([0, array, list]);
        let page = Projection::build(&doc, &expanded, &HashMap::from([(array, 2)]));
        assert_eq!(page.blocks.len(), 4);
        assert_eq!(page.count, 4 + 1 + 44);
        assert_eq!(page.row(2), Some((Row::Pager(array), 2)));
        assert_eq!(page.row(3), Some((Row::Element(array, 256), 2)));
        assert_eq!(page.index(Row::Element(array, 299)), Some(46));
        assert_eq!(page.index(Row::Element(array, 255)), None);
        assert_eq!(
            copy_text(&doc, Row::Element(array, 299), Column::Value).as_deref(),
            Some("299")
        );
        assert!(copy_text(&doc, Row::Tag(array), Column::Value).is_none());
        assert_eq!(type_label(TagKind::List, Some(TagKind::End)), "List<End>");
    }

    #[test]
    fn explicit_search_reveals_result_and_returns_tree_keyboard_focus() {
        use crate::localization::Localization;
        use egui::{Context, Modifiers, OutputCommand, RawInput};
        let ctx = Context::default();
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 420.));
        let doc = Arc::new(fixture());
        let target = doc.search("abc").ids[0];
        let parent = doc.node(target).unwrap().parent.unwrap();
        let model = EditorNbt {
            epoch: 1,
            id: FileId::Live(9),
            data: Some(doc),
            notice: Key::NbtReadOnly,
        };
        let owner = Id::unique(("nbt-tree-owner", model.epoch, model.id));
        let search = Id::unique(("nbt-search", (model.epoch, model.id)));
        let frame = |mut events: Vec<Event>, modifiers| {
            events.insert(0, Event::ModifiersChanged(modifiers));
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| studio.nbt_view(ui, rect, &model, true, &mut Vec::new()),
            )
        };
        let key = |key, modifiers| Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        };
        let ctrl = Modifiers::COMMAND | Modifiers::CTRL;
        let state = || ctx.data(|data| data.get_temp::<State>(State::key()).unwrap());
        frame(vec![], Modifiers::NONE).drop_without_applying_deltas();
        frame(vec![key(egui::Key::F, ctrl)], ctrl).drop_without_applying_deltas();
        assert!(ctx.memory(|m| m.has_focus(search)));
        frame(vec![Event::Text("abc".into())], Modifiers::NONE).drop_without_applying_deltas();
        assert!(
            state().search.is_none(),
            "ввод сам по себе не запускает обход NBT"
        );
        frame(
            vec![key(egui::Key::Enter, Modifiers::NONE)],
            Modifiers::NONE,
        )
        .drop_without_applying_deltas();
        assert!(ctx.memory(|m| m.has_focus(owner)));
        assert_eq!(state().selected, (Row::Tag(target), Column::Value));
        let output = frame(vec![Event::Copy], ctrl);
        assert!(
            output
                .platform_output
                .commands
                .iter()
                .any(|command| matches!(command, OutputCommand::CopyText(text) if text == "abc"))
        );
        output.drop_without_applying_deltas();
        frame(
            vec![key(egui::Key::ArrowLeft, Modifiers::NONE)],
            Modifiers::NONE,
        )
        .drop_without_applying_deltas();
        assert_eq!(state().selected.0, Row::Tag(parent));
    }

    #[test]
    fn display_escapes_control_chars_and_bounds_long_previews() {
        assert_eq!(
            preview("Привет\n\0\u{202e}", false),
            "Привет\\n\\u{0}\\u{202e}"
        );
        let long = "β".repeat(500);
        assert_eq!(preview(&long, false).chars().count(), PREVIEW_CHARS + 1);
        assert_eq!(preview("β😀\0", true), "β😀\\u{0}…");
    }
}
