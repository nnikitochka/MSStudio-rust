//! Экономный просмотр NBT: виртуальные строки SNBT и сведения о двоичных типах.
mod projection;
mod text;

use super::super::{
    Studio,
    action_popup::{self, Entry, Trigger},
    scroll::{self, IslandScrollArea},
    widgets::{color, section},
};
use super::{folding::Marker, gutter, viewport::Viewport};
use crate::ui::keymap;
use crate::{
    localization::Key,
    presentation::{Action, EditorNbt, Icon},
    theme::metrics,
    workspace::FileId,
};
use eframe::egui::{
    self, Align, Event, FontId, Id, Layout, Margin, Rect, ScrollArea, Sense, TextEdit, Ui, pos2,
    text::CCursor, vec2,
};
use msstudio::keymap::ActionId;
use msstudio::nbt::{NbtDocument, NodeId, TagKind};
use projection::{ARRAY_PAGE, ArrayPage, Projection, Row, container, full_spans};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

const ROW_HEIGHT: f32 = metrics::EDITOR_LINE_HEIGHT;
type Owner = (u64, FileId);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Column {
    Name,
    Value,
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
    spans: Arc<[u32]>,
    rows: Arc<Projection>,
    max_width: f32,
    width_scale: u32,
    search_open: bool,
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
        let spans: Arc<[u32]> = full_spans(doc).into();
        let rows = Arc::new(Projection::build(doc, &spans, &expanded, &pages));
        Self {
            owner: (model.epoch, model.id),
            source: Arc::downgrade(doc),
            expanded: Arc::new(expanded),
            pages: Arc::new(pages),
            spans,
            rows,
            max_width: 0.,
            width_scale: 0,
            search_open: false,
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
        self.rows = Arc::new(Projection::build(
            doc,
            &self.spans,
            &self.expanded,
            &self.pages,
        ));
        self.max_width = 0.;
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
        self.reveal = Some(Row::Element(id, page * ARRAY_PAGE));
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
        let next_selectable = |rows: &Projection, index: usize, delta: isize| {
            let mut next = index.saturating_add_signed(delta);
            while next < rows.count && next != index {
                if let Some(info) = rows.row(next)
                    && info.row.selectable()
                {
                    return Some(info.row);
                }
                let moved = next.saturating_add_signed(delta);
                if moved == next {
                    break;
                }
                next = moved;
            }
            None
        };
        match key {
            egui::Key::ArrowUp | egui::Key::ArrowDown => {
                let delta = if key == egui::Key::ArrowUp { -1 } else { 1 };
                if let Some(next) = next_selectable(&self.rows, index, delta) {
                    self.choose(doc, next);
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
                } else if let Some(next) = next_selectable(&self.rows, index, 1) {
                    self.choose(doc, next);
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
pub(super) fn retain(ctx: &egui::Context, model: Option<&EditorNbt>) {
    let removed = ctx.data_mut(|data| {
        let state = data.get_temp::<State>(State::key())?;
        if model.is_some_and(|model| state.matches(model)) {
            return None;
        }
        data.remove::<State>(State::key());
        data.remove::<egui::scroll_area::State>(scroll::state_id("nbt-tree", state.owner));
        data.remove::<egui::text_edit::TextEditState>(Id::unique(("nbt-search", state.owner)));
        Some(state.owner)
    });
    if let Some(owner) = removed {
        ctx.memory_mut(|m| {
            m.surrender_focus(Id::unique(("nbt-tree-owner", owner.0, owner.1)));
            m.surrender_focus(Id::unique(("nbt-search", owner)));
        });
    }
}

pub(super) fn takes_escape(ctx: &egui::Context, model: &EditorNbt) -> bool {
    ctx.data(|data| {
        data.get_temp::<State>(State::key())
            .is_some_and(|state| state.matches(model) && state.search_open)
    })
}

fn copy_text(doc: &NbtDocument, row: Row, column: Column) -> Option<String> {
    match (row, column) {
        (Row::Tag(id), Column::Name) => doc.snbt_name_preview(id, usize::MAX).map(|(name, _)| name),
        (Row::Tag(id), Column::Value) => doc
            .snbt_value_preview(id, usize::MAX)
            .map(|(value, _)| value),
        (Row::Element(id, index), Column::Value) => Some(text::array_literal(
            doc.array_value(id, index)?,
            doc.node(id)?.kind,
        )),
        _ => None,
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
    ) -> bool {
        let t = self.localization;
        let mut child = section(ui, "nbt-view", body, Layout::top_down(Align::Min));
        let Some(doc) = model.data.as_ref() else {
            child.add_space((body.height() * 0.5 - 24.).max(0.));
            child.vertical_centered(|ui| {
                ui.weak(t.text(model.notice));
            });
            return false;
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
        let keyboard_here = enabled && editor_active && !egui::Popup::is_any_open(child.ctx());
        let bindings = keymap::active(child.ctx());
        if keyboard_here
            && child
                .ctx()
                .memory(|m| m.focused().is_none_or(|id| id == owner || id == search_id))
            && child.input_mut(|input| bindings.consume_once(ActionId::Find, input))
        {
            state.search_open = true;
            child.ctx().memory_mut(|m| m.request_focus(search_id));
        }
        if model.notice != Key::NbtReadOnly {
            child.horizontal(|ui| {
                ui.add_space(6.);
                ui.weak(t.text(model.notice));
            });
        }
        let mut search_activated = false;
        if state.search_open {
            if keyboard_here
                && child
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                state.search_open = false;
                child.ctx().memory_mut(|m| m.request_focus(owner));
                search_activated = true;
            } else {
                child.add_space(6.);
                child.horizontal(|ui| {
                    ui.add_space(6.);
                    let response = ui.add(TextEdit::singleline(&mut state.query).id(search_id)
                        .hint_text(t.text(Key::NbtSearch)).char_limit(256)
                        .desired_width((ui.available_width() - 150.).max(60.)))
                        .on_hover_text(t.text(Key::NbtSearchScope));
                    if enabled && response.clicked() { actions.push(Action::FocusEditor); }
                    if enabled && response.changed() { state.search = None; }
                    let enter = keyboard_here && ui.ctx().current_pass_index() == 0
                        && (response.has_focus() || response.lost_focus())
                        && ui.input(|input| input.raw.events.iter().any(|event| matches!(event, Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none())));
                    if enter {
                        search_activated = state.submit_search(doc);
                        ui.memory_mut(|m| m.request_focus(if search_activated { owner } else { search_id }));
                    }
                    if let Some(search) = &state.search {
                        let (selected, count, limited) = (search.selected, search.ids.len(), search.limited);
                        if count == 0 { ui.weak(t.text(Key::NbtSearchEmpty)); }
                        else {
                            if ui.add_enabled(enabled, egui::Button::new("‹")).clicked() {
                                search_activated = state.search_step(doc, false);
                                if search_activated { ui.memory_mut(|m| m.request_focus(owner)); actions.push(Action::FocusEditor); }
                            }
                            ui.weak(format!("{} / {}{}", selected + 1, count, if limited { "+" } else { "" }))
                                .on_hover_text(t.text(if limited { Key::NbtSearchLimited } else { Key::NbtSearchScope }));
                            if ui.add_enabled(enabled, egui::Button::new("›")).clicked() {
                                search_activated = state.search_step(doc, true);
                                if search_activated { ui.memory_mut(|m| m.request_focus(owner)); actions.push(Action::FocusEditor); }
                            }
                        }
                    }
                    if ui.add_enabled(enabled, egui::Button::new("×")).on_hover_text(t.text(Key::EditorFindClose)).clicked() {
                        state.search_open = false;
                        search_activated = true;
                        ui.memory_mut(|m| m.request_focus(owner));
                    }
                });
            }
        }
        let view = child.available_rect_before_wrap();
        if !view.is_positive() {
            return state.search_open;
        }
        let viewport = Viewport::new(
            &child,
            view,
            state.spans.first().copied().unwrap_or(1) as usize,
            &self.palette.editor,
        );
        let gutter = &viewport.gutter;
        let cell = viewport.cell_width;
        if state.width_scale != cell.to_bits() {
            state.max_width = 0.;
            state.width_scale = cell.to_bits();
        }
        let content_rect = gutter.content();
        let (mut tree, mut area) = scroll::section(
            &mut child,
            "nbt-tree",
            state.owner,
            content_rect,
            Layout::top_down(Align::Min),
            ScrollArea::both().auto_shrink([false, false]),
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
            if top < offset || top + ROW_HEIGHT > content_rect.height() + offset {
                area = area.vertical_scroll_offset((top - content_rect.height() * 0.4).max(0.));
            }
        }
        let rows = state.rows.clone();
        let mut command = None;
        let selected = state.selected;
        let mut copy = false;
        let mut measured_width = state.max_width;
        area.content_margin(Margin {
            left: gutter::TEXT_INSET,
            right: 4,
            top: super::viewport::CONTENT_TOP,
            bottom: scroll::editor_bottom_inset(content_rect.height()),
        })
        .show_island_rows(&mut tree, ROW_HEIGHT, rows.count, |content, visible| {
            content.spacing_mut().item_spacing.y = 0.;
            gutter.forward_wheel(&child, content);
            content.set_min_width(state.max_width);
            for index in visible {
                let Some(info) = rows.row(index) else {
                    continue;
                };
                let row = info.row;
                let Some(node) = doc.node(row.node()) else {
                    continue;
                };
                let expanded = state.expanded.contains(&row.node());
                let line = text::layout(doc, info, expanded, &self.palette.editor);
                let galley = content.fonts_mut(|f| f.layout_job(line.job));
                let type_galley = line.hint.as_ref().map(|hint| {
                    content.painter().layout_no_wrap(
                        hint.clone(),
                        FontId::proportional(metrics::BODY_SIZE - 2.),
                        color(self.palette.muted),
                    )
                });
                let indent = info.depth as f32 * cell * 2.;
                let width = indent
                    + galley.size().x
                    + type_galley.as_ref().map_or(0., |g| g.size().x + 18.);
                measured_width = measured_width.max(width);
                let (rect, response) = content.allocate_exact_size(
                    vec2(content.available_width().max(width), ROW_HEIGHT),
                    Sense::click(),
                );
                let painter = content.painter();
                let active = selected.0 == row;
                if active {
                    painter.rect_filled(rect, 0., color(self.palette.editor.current_line));
                    gutter.highlight(rect);
                }
                if let Some(line) = info.line {
                    gutter.number(line as usize, rect.center().y, active);
                }
                let origin = pos2(
                    rect.left() + indent,
                    rect.center().y - galley.size().y * 0.5,
                );
                let token_rect = |span: &std::ops::Range<usize>| {
                    let a = galley.pos_from_cursor(CCursor::new(span.start)).min.x + origin.x;
                    let b = galley.pos_from_cursor(CCursor::new(span.end)).min.x + origin.x;
                    Rect::from_min_max(
                        pos2(a, rect.top() + 2.),
                        pos2(b.max(a + 1.), rect.bottom() - 2.),
                    )
                };
                if active
                    && let Some(span) = if selected.1 == Column::Name {
                        line.name.as_ref()
                    } else {
                        line.value.as_ref()
                    }
                {
                    painter.rect_filled(
                        token_rect(span),
                        2.,
                        color(if editor_active {
                            self.palette.editor.selection
                        } else {
                            self.palette.editor.inactive_selection
                        }),
                    );
                } else if line.folded
                    && let Some(span) = &line.value
                {
                    painter.rect_filled(
                        token_rect(span),
                        2.,
                        color(self.palette.editor.folded_background),
                    );
                }
                painter.galley(origin, galley.clone(), color(self.palette.editor.text));
                if let Some(hint) = type_galley {
                    let hint_rect = Rect::from_min_size(
                        pos2(
                            origin.x + galley.size().x + 9.,
                            rect.center().y - hint.size().y * 0.5 - 1.,
                        ),
                        hint.size() + vec2(8., 2.),
                    );
                    painter.rect_filled(hint_rect, 3., color(self.palette.alternate));
                    painter.galley(
                        hint_rect.min + vec2(4., 1.),
                        hint,
                        color(self.palette.muted),
                    );
                }
                if matches!(row, Row::Tag(_)) && container(node.kind) && node.child_count > 0 {
                    let marker = if expanded {
                        Marker::Top
                    } else {
                        Marker::Collapsed
                    };
                    if gutter
                        .folding_marker(
                            &child,
                            rect,
                            owner.with(("fold", row.node())),
                            marker,
                            t.text(if expanded {
                                Key::FoldCollapse
                            } else {
                                Key::FoldExpand
                            }),
                            child.clip_rect(),
                        )
                        .clicked()
                        && enabled
                    {
                        command = Some(Command::Toggle(row.node()));
                        child.ctx().memory_mut(|m| m.request_focus(owner));
                        actions.push(Action::FocusEditor);
                    }
                }
                if let Row::Gap(id, next) = row {
                    let page = ArrayPage::new(
                        node.child_count,
                        state.pages.get(&id).copied().unwrap_or(0),
                    );
                    let (first, last) = if next {
                        (page.start + page.count + 1, page.total)
                    } else {
                        (1, page.start)
                    };
                    let label = t
                        .text(Key::NbtChunk)
                        .replace("{first}", &first.to_string())
                        .replace("{last}", &last.to_string())
                        .replace("{total}", &page.total.to_string());
                    let label = painter.layout_no_wrap(
                        label,
                        FontId::proportional(metrics::BODY_SIZE - 1.),
                        color(self.palette.muted),
                    );
                    measured_width =
                        measured_width.max(indent + galley.size().x + 8. + label.size().x);
                    painter.galley(
                        pos2(
                            origin.x + galley.size().x + 8.,
                            rect.center().y - label.size().y * 0.5,
                        ),
                        label,
                        color(self.palette.muted),
                    );
                    if response.clicked() && enabled {
                        command = Some(Command::ArrayPage(id, next));
                        child.ctx().memory_mut(|m| m.request_focus(owner));
                        actions.push(Action::FocusEditor);
                    }
                    response.on_hover_text(t.text(if next {
                        Key::NbtNextChunk
                    } else {
                        Key::NbtPreviousChunk
                    }));
                    continue;
                }
                if enabled && response.clicked() {
                    content.memory_mut(|m| m.request_focus(owner));
                    actions.push(Action::FocusEditor);
                    let point = response.interact_pointer_pos().unwrap_or(rect.center());
                    let selected_row = if matches!(row, Row::Close(_)) {
                        Row::Tag(row.node())
                    } else {
                        row
                    };
                    if matches!(row, Row::Tag(_))
                        && container(node.kind)
                        && node.child_count > 0
                        && (response.double_clicked()
                            || line.folded
                                && line
                                    .value
                                    .as_ref()
                                    .is_some_and(|span| token_rect(span).contains(point)))
                    {
                        command = Some(Command::Toggle(row.node()));
                    } else {
                        let column = if matches!(row, Row::Element(..))
                            || line
                                .name
                                .as_ref()
                                .is_none_or(|span| !token_rect(span).contains(point))
                                && !container(node.kind)
                        {
                            Column::Value
                        } else {
                            Column::Name
                        };
                        command = Some(Command::Select(selected_row, column));
                    }
                }
                if response.hovered() {
                    let kind = if matches!(row, Row::Element(..)) {
                        text::array_kind(node.kind)
                    } else {
                        node.kind
                    };
                    let mut hint = text::type_label(
                        kind,
                        if matches!(row, Row::Element(..)) {
                            None
                        } else {
                            node.list_type
                        },
                    );
                    if container(kind) {
                        hint.push_str(&format!(
                            " · {}",
                            t.text(Key::NbtCount)
                                .replace("{n}", &node.child_count.to_string())
                        ));
                    }
                    if row.node() == doc.root() {
                        hint.push_str(&format!(
                            " · {} · {}",
                            doc.compression().label(),
                            t.text(model.notice)
                        ));
                    }
                    response.clone().on_hover_text(hint);
                }
                let column =
                    action_popup::context_menu(&response, Trigger::Widget, self.palette, || {
                        [
                            (Column::Name, Key::NbtCopyName),
                            (Column::Value, Key::NbtCopyValue),
                        ]
                        .into_iter()
                        .map(|(column, key)| {
                            let available = match (row, column) {
                                (Row::Tag(id), Column::Name) => doc.name_preview(id, 1).is_some(),
                                (Row::Tag(_), Column::Value) => !container(node.kind),
                                (Row::Element(..), Column::Value) => true,
                                _ => false,
                            };
                            Entry::Command {
                                label: t.text(key),
                                icon: Some(Icon::Copy),
                                enabled: enabled && available,
                                shortcut: None,
                                action: column,
                            }
                        })
                        .collect()
                    });
                if let Some(text) = column.and_then(|column| copy_text(doc, row, column)) {
                    response.ctx.copy_text(text);
                }
            }
        });
        if measured_width > state.max_width {
            state.max_width = measured_width;
            child.ctx().request_repaint();
        }
        let mut navigation = None;
        if keyboard_here && !search_activated && child.ctx().memory(|m| m.has_focus(owner)) {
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
            child.input_mut(|input| {
                input.events.retain(|event| {
                    if bindings.matches(ActionId::EditorCopy, event) {
                        copy = true;
                        false
                    } else if matches!(event, Event::Copy) {
                        false
                    } else if let Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = event
                        && modifiers.is_none()
                        && matches!(
                            key,
                            egui::Key::ArrowLeft
                                | egui::Key::ArrowRight
                                | egui::Key::ArrowUp
                                | egui::Key::ArrowDown
                        )
                    {
                        navigation = Some(*key);
                        false
                    } else {
                        true
                    }
                })
            });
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
        if command.is_some() {
            child.ctx().request_repaint();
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
        let search_open = state.search_open;
        if child.is_enabled() {
            child
                .ctx()
                .data_mut(|data| data.insert_temp(State::key(), state));
        }
        search_open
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
    fn json_projection_preserves_anchors_commas_and_sparse_arrays() {
        let doc = fixture();
        let ids = doc.children(doc.root()).collect::<Vec<_>>();
        let (array, list) = (ids[0], ids[1]);
        let spans = full_spans(&doc);
        assert_eq!(spans[0], 309);
        let collapsed = Projection::build(&doc, &spans, &HashSet::from([0]), &HashMap::new());
        assert_eq!(collapsed.count, 4);
        assert_eq!(collapsed.row(1).unwrap().line, Some(2));
        assert!(collapsed.row(1).unwrap().comma);
        assert_eq!(collapsed.row(2).unwrap().line, Some(304));
        assert!(!collapsed.row(2).unwrap().comma);
        let expanded = HashSet::from([0, array, list]);
        let page = Projection::build(&doc, &spans, &expanded, &HashMap::from([(array, 2)]));
        assert_eq!(page.count, 52);
        assert!(page.run_count() < 12);
        assert_eq!(page.row(2).unwrap().row, Row::Gap(array, false));
        assert_eq!(page.row(2).unwrap().line, None);
        assert_eq!(page.row(3).unwrap().row, Row::Element(array, 256));
        assert_eq!(page.row(3).unwrap().line, Some(259));
        assert!(page.row(3).unwrap().comma);
        assert_eq!(page.index(Row::Element(array, 299)), Some(46));
        assert!(!page.row(46).unwrap().comma);
        assert_eq!(page.row(47).unwrap().row, Row::Close(array));
        assert!(page.row(47).unwrap().comma);
        assert_eq!(page.index(Row::Element(array, 255)), None);
        assert_eq!(page.row(51).unwrap().line, Some(309));
        assert_eq!(
            copy_text(&doc, Row::Element(array, 299), Column::Value).as_deref(),
            Some("299")
        );
        assert!(copy_text(&doc, Row::Tag(array), Column::Value).is_none());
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
                |ui| {
                    let _ = studio.nbt_view(ui, rect, &model, true, &mut Vec::new());
                },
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
            output.platform_output.commands.iter().any(
                |command| matches!(command, OutputCommand::CopyText(text) if text == r#""abc""#)
            )
        );
        output.drop_without_applying_deltas();
        frame(
            vec![key(egui::Key::ArrowLeft, Modifiers::NONE)],
            Modifiers::NONE,
        )
        .drop_without_applying_deltas();
        assert_eq!(state().selected.0, Row::Tag(parent));
    }
}
