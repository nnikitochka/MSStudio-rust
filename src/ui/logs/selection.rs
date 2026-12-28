//! Selection in the single immutable read-only page. Text and styled galley
//! stay shared; the selection paints only visible row geometry, never clones
//! selected meshes or creates a second text buffer.
use std::sync::{Arc, Weak};

use crate::ui::keymap;
use eframe::egui::{
    self, Color32, CursorIcon, Event, FontId, Galley, Id, Margin, Pos2, Rect, Ui, Vec2,
    epaint::text::cursor::LayoutCursor,
    pos2,
    style::ScrollAnimation,
    text::{CCursor, CCursorRange, CharIndex},
    text_selection::{LabelSelectionState, TextCursorState},
    vec2,
};
use msstudio::keymap::ActionId;

use crate::{
    presentation::Action,
    theme::metrics,
    ui::selection_scroll::{Timer, overflow},
};

use super::ReadOnlyPage;

fn state_id() -> Id {
    Id::unique("read-only-page-selection")
}

pub(in crate::ui) fn clear(context: &egui::Context) {
    context.data_mut(|data| data.remove::<Selection>(state_id()));
}

/// Cancel an ongoing pointer selection without discarding its canonical
/// range. A scrollbar owns scrolling, never the text selection lead.
pub(in crate::ui) fn stop_drag(context: &egui::Context, widget: Id) {
    context.data_mut(|data| {
        if let Some(mut state) = data.get_temp::<Selection>(state_id())
            && state.owner.widget == widget
            && state.drag.is_some()
        {
            state.cancel_drag(true);
            data.insert_temp(state_id(), state);
        }
    });
}

#[derive(Clone)]
struct Owner {
    widget: Id,
    offset: u64,
    visible: Weak<str>,
    generation: Option<u64>,
}

impl Owner {
    fn new(page: &ReadOnlyPage<'_>) -> Self {
        Self {
            widget: page.widget,
            offset: page.offset,
            visible: Arc::downgrade(page.visible),
            generation: page.generation,
        }
    }

    fn matches(&self, page: &ReadOnlyPage<'_>) -> bool {
        self.widget == page.widget
            && self.generation == page.generation
            && self.offset == page.offset
            && self.visible.ptr_eq(&Arc::downgrade(page.visible))
    }
    fn same_stream(&self, page: &ReadOnlyPage<'_>) -> bool {
        self.widget == page.widget
            && self.generation.is_some()
            && self.generation == page.generation
    }
}

#[derive(Clone, Copy)]
struct Canonical {
    primary: (u64, bool),
    secondary: (u64, bool),
}
impl Canonical {
    fn from_range(page: &ReadOnlyPage<'_>, range: CCursorRange) -> Self {
        let at = |cursor: CCursor| {
            let byte = page
                .visible
                .char_indices()
                .nth(cursor.index.0)
                .map_or(page.visible.len(), |(i, _)| i);
            (page.raw_at(byte), cursor.prefer_next_row)
        };
        Self {
            primary: at(range.primary),
            secondary: at(range.secondary),
        }
    }
    fn into_range(self, page: &ReadOnlyPage<'_>) -> Option<CCursorRange> {
        let at = |(byte, prefer_next_row): (u64, bool)| {
            let local = page.visible_at(byte)?;
            Some(CCursor {
                index: CharIndex(page.visible.get(..local)?.chars().count()),
                prefer_next_row,
            })
        };
        Some(CCursorRange {
            primary: at(self.primary)?,
            secondary: at(self.secondary)?,
            h_pos: None,
        })
    }
    fn range(self) -> std::ops::Range<u64> {
        self.primary.0.min(self.secondary.0)..self.primary.0.max(self.secondary.0)
    }
}

#[derive(Clone)]
struct Drag {
    // The accepted visual lead, including word/line snap. TextCursorState
    // retains the original granular anchor independently.
    lead: CCursor,
    clip: Rect,
    galley: Weak<Galley>,
    pointer: Pos2,
    moved: bool,
    timer: Timer,
}

#[derive(Clone)]
struct Geometry {
    galley: Weak<Galley>,
    range: CCursorRange,
    start: LayoutCursor,
    end: LayoutCursor,
}

#[derive(Clone)]
struct Selection {
    owner: Owner,
    frame: u64,
    cursor: TextCursorState,
    drag: Option<Drag>,
    settled: Option<CCursorRange>,
    geometry: Option<Geometry>,
    canonical: Option<(CCursorRange, Canonical)>,
    canonical_text: Option<Arc<str>>,
}

impl Selection {
    fn new(page: &ReadOnlyPage<'_>, frame: u64) -> Self {
        Self {
            owner: Owner::new(page),
            frame,
            cursor: TextCursorState::default(),
            drag: None,
            settled: None,
            geometry: None,
            canonical: None,
            canonical_text: None,
        }
    }

    fn cancel_drag(&mut self, discard_settlement: bool) {
        self.drag = None;
        if discard_settlement {
            self.settled = self.cursor.char_range();
        }
    }

    fn clear(&mut self) {
        self.cursor = TextCursorState::default();
        self.drag = None;
        self.settled = None;
        self.geometry = None;
        self.canonical = None;
        self.canonical_text = None;
    }
    fn remember(&mut self, page: &ReadOnlyPage<'_>) {
        if page.generation.is_none() {
            return;
        }
        let Some(range) = self.cursor.char_range() else {
            self.canonical = None;
            self.canonical_text = None;
            return;
        };
        if self.canonical.is_none_or(|(old, _)| old != range) {
            self.canonical = Some((range, Canonical::from_range(page, range)));
            self.canonical_text = page.projected.then(|| page.visible.clone());
        }
    }
    fn verified_range(
        &self,
        page: &ReadOnlyPage<'_>,
        old: CCursorRange,
        absolute: Canonical,
    ) -> Option<CCursorRange> {
        let range = absolute.into_range(page)?;
        if let Some(text) = &self.canonical_text
            && old.slice_str(text) != range.slice_str(page.visible)
        {
            // Same raw coordinates are insufficient if a bounded context
            // changes a transformed fragment. Never copy different text.
            return None;
        }
        Some(range)
    }
    fn rebase(&mut self, page: &ReadOnlyPage<'_>, galley: &Arc<Galley>) -> bool {
        if !self.owner.same_stream(page) {
            return false;
        }
        let Some((old, absolute)) = self.canonical else {
            self.owner = Owner::new(page);
            return true;
        };
        let Some(range) = self.verified_range(page, old, absolute) else {
            return false;
        };
        self.owner = Owner::new(page);
        self.cursor = TextCursorState::from(range);
        self.canonical = Some((range, absolute));
        self.canonical_text = page.projected.then(|| page.visible.clone());
        self.geometry = None;
        if self.settled == Some(old) {
            self.settled = Some(range)
        } else {
            self.settled = None;
        }
        if let Some(drag) = &mut self.drag {
            drag.lead = range.primary;
            drag.galley = Arc::downgrade(galley);
        }
        true
    }
}

/// The IDEA timer moves the last visual row/column, not the mouse position.
/// Address characters, including newlines, without treating UTF-8 bytes as
/// columns or wrapping horizontal movement into another logical line.
fn advance(galley: &Galley, lead: CCursor, dx: i32, dy: i32) -> CCursor {
    let from = galley.layout_from_cursor(lead);
    if galley.rows.is_empty() {
        return galley.begin();
    }
    let row = from.row.saturating_add_signed(dy as isize);
    if row >= galley.rows.len() {
        return galley.end();
    }
    let mut row_start = lead.index.0.saturating_sub(from.column.0);
    if row < from.row {
        row_start = row_start.saturating_sub(
            galley.rows[row..from.row]
                .iter()
                .map(|r| r.char_count_including_newline().0)
                .sum(),
        );
    } else if row > from.row {
        row_start += galley.rows[from.row..row]
            .iter()
            .map(|r| r.char_count_including_newline().0)
            .sum::<usize>();
    }
    let count = galley.rows[row].char_count_excluding_newline().0;
    let col = from.column.0.saturating_add_signed(dx as isize).min(count);
    CCursor {
        index: CharIndex(row_start + col),
        prefer_next_row: col < count,
    }
}

fn max_offset(galley: &Galley, viewport: Rect, margin: Margin) -> Vec2 {
    (galley.size()
        + vec2(
            f32::from(margin.left) + f32::from(margin.right),
            f32::from(margin.top) + f32::from(margin.bottom),
        )
        - viewport.size())
    .max(Vec2::ZERO)
}

fn scrollbar_press(pos: Pos2, clip: Rect, max: Vec2) -> bool {
    // A real overlay scrollbar owns its full 7px + outer margin. Moving
    // through this strip with an already captured text drag is still valid.
    let width = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
    (max.y > 0. && pos.x >= clip.right() - width) || (max.x > 0. && pos.y >= clip.bottom() - width)
}

fn axes(
    raw: [i32; 2],
    active: [i32; 2],
    lead: CCursor,
    galley: &Galley,
    viewport: Rect,
    max: Vec2,
) -> [i32; 2] {
    let mut result = raw;
    for (axis, d) in raw.into_iter().enumerate() {
        let offset = viewport.min[axis];
        let at_boundary = d < 0 && offset <= 0.5 || d > 0 && offset >= max[axis] - 0.5;
        let (dx, dy) = if axis == 0 {
            (d.signum(), 0)
        } else {
            (0, d.signum())
        };
        // A running outside gesture continues through the last visible rows
        // even after RELATIVE reveal has hit its scroll offset bound. A new
        // outside direction at an exhausted scroll edge never starts a timer.
        if (at_boundary && active[axis] != d.signum())
            || (d != 0 && advance(galley, lead, dx, dy) == lead)
        {
            result[axis] = 0;
        }
    }
    result
}

fn accepted_lead(cursor: &mut TextCursorState, previous: CCursor, requested: CCursor) -> CCursor {
    let Some(mut range) = cursor.char_range() else {
        return requested;
    };
    if range.primary == previous
        && requested != previous
        && range.contains(CCursorRange::one(requested))
    {
        // Reversing across a pinned word/line can leave the same selected
        // range. Switch its orientation without changing its bounds, keeping
        // TextCursorState's granular anchor intact, instead of getting stuck
        // inside that word/line every timer tick.
        let [min, max] = range.sorted_cursors();
        let (primary, secondary) = if requested.index < previous.index {
            (min, max)
        } else {
            (max, min)
        };
        range.primary = primary;
        range.secondary = secondary;
        cursor.set_char_range(Some(range));
    }
    range.primary
}

fn relative_axis(start: f32, end: f32, near: f32, far: f32, context: f32) -> f32 {
    // ScrollPositionCalculatorImpl RELATIVE, default jumps=0, one vertical
    // row/three mono columns context. For a very narrow viewport center.
    let a = start - context;
    let b = end + context;
    if b - a > far - near {
        (start + end - near - far) * 0.5
    } else if a < near {
        a - near
    } else if b > far {
        b - far
    } else {
        0.
    }
}

fn reveal(
    ui: &Ui,
    galley: &Galley,
    lead: CCursor,
    origin: Pos2,
    clip: Rect,
    viewport: Rect,
    max: Vec2,
) {
    let caret = galley.pos_from_cursor(lead).translate(origin.to_vec2());
    let space = ui.fonts_mut(|fonts| fonts.glyph_width(&FontId::monospace(14.), ' '));
    let requested = vec2(
        relative_axis(
            caret.left(),
            caret.right(),
            clip.left(),
            clip.right(),
            space * 3.,
        ),
        relative_axis(
            caret.top(),
            caret.bottom(),
            clip.top(),
            clip.bottom(),
            metrics::EDITOR_LINE_HEIGHT,
        ),
    );
    let offset = viewport.min.to_vec2();
    let delta = (offset + requested).clamp(Vec2::ZERO, max) - offset;
    if delta != Vec2::ZERO {
        ui.scroll_with_delta_animation(-delta, ScrollAnimation::none());
        ui.ctx().request_repaint();
    }
}

fn select_text(galley: &Galley, range: CCursorRange) -> String {
    // Keep the existing selectable-label Ctrl+C/Cut behavior for a single
    // caret and all-selected text. Never reconstruct raw ANSI source.
    if range.is_empty() {
        galley.text().to_owned()
    } else {
        range.slice_str(galley.text()).to_owned()
    }
}

fn modified_cursor(
    os: egui::os::OperatingSystem,
    bindings: &keymap::Bindings,
    event: &Event,
    range: &mut CCursorRange,
    galley: &Galley,
) -> bool {
    use egui::{Key, Modifiers};
    let word = if os == egui::os::OperatingSystem::Mac {
        Modifiers::ALT
    } else {
        Modifiers::CTRL
    };
    for (action, key, mods) in [
        (ActionId::WordLeft, Key::ArrowLeft, word),
        (ActionId::WordRight, Key::ArrowRight, word),
        (
            ActionId::ExtendWordLeft,
            Key::ArrowLeft,
            word | Modifiers::SHIFT,
        ),
        (
            ActionId::ExtendWordRight,
            Key::ArrowRight,
            word | Modifiers::SHIFT,
        ),
        (ActionId::LineStart, Key::Home, Modifiers::NONE),
        (ActionId::LineEnd, Key::End, Modifiers::NONE),
        (ActionId::ExtendLineStart, Key::Home, Modifiers::SHIFT),
        (ActionId::ExtendLineEnd, Key::End, Modifiers::SHIFT),
    ] {
        if bindings.matches(action, event) {
            return range.on_key_press(os, galley, &mods, key);
        }
    }
    false
}

fn keyboard(ui: &Ui, state: &mut Selection, galley: &Galley, widget: Id, continuous: bool) {
    let mut range = state
        .cursor
        .char_range()
        .unwrap_or_else(|| CCursorRange::one(galley.begin()));
    let mut copied = None;
    let mut changed = false;
    let os = ui.ctx().os();
    let bindings = keymap::active(ui.ctx());
    ui.input_mut(|input| {
        input.events.retain(|event| {
            if bindings.matches(ActionId::EditorCopy, event)
                || bindings.matches(ActionId::EditorCut, event)
            {
                if !continuous || !range.is_empty() {
                    copied = Some(select_text(galley, range));
                }
                false
            } else if bindings.matches(ActionId::EditorSelectAll, event) {
                range = CCursorRange::select_all(galley);
                changed = true;
                false
            } else if let Some((start, extend)) = [
                (ActionId::DocumentStart, true, false),
                (ActionId::DocumentEnd, false, false),
                (ActionId::ExtendDocumentStart, true, true),
                (ActionId::ExtendDocumentEnd, false, true),
            ]
            .into_iter()
            .find_map(|(action, start, extend)| {
                bindings.matches(action, event).then_some((start, extend))
            }) {
                // Абсолютный переход для непрерывного окна перехватывается
                // раньше; выделение ограничено реально загруженным фрагментом.
                let caret = if start { galley.begin() } else { galley.end() };
                range = if extend {
                    CCursorRange::two(range.secondary, caret)
                } else {
                    CCursorRange::one(caret)
                };
                changed = true;
                false
            } else if modified_cursor(os, &bindings, event, &mut range, galley) {
                changed = true;
                false
            } else if matches!(event, Event::Copy | Event::Cut)
                || matches!(event, Event::Key {
                    key: egui::Key::A | egui::Key::Home | egui::Key::End,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.command && !modifiers.alt)
                || matches!(event, Event::Key {
                    key: egui::Key::ArrowLeft | egui::Key::ArrowRight,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.ctrl || modifiers.mac_cmd)
            {
                // Не оставляем за egui старое действие после переназначения.
                false
            } else if matches!(event, Event::Key { modifiers, .. } if modifiers.alt) {
                true
            } else {
                let handled = range.on_event(os, event, galley, widget);
                changed |= handled;
                !handled
            }
        });
    });
    if changed {
        state.cursor.set_char_range(Some(range));
    }
    if let Some(text) = copied {
        ui.ctx().copy_text(text);
    }
}

fn visible_rects<'a>(
    galley: &'a Galley,
    geo: &Geometry,
    origin: Pos2,
    clip: Rect,
) -> impl Iterator<Item = (Rect, bool)> + 'a {
    let start = geo.start;
    let end = geo.end;
    let first = galley
        .rows
        .partition_point(|r| r.max_y() + origin.y < clip.top())
        .max(start.row);
    let after = galley
        .rows
        .partition_point(|r| r.min_y() + origin.y <= clip.bottom())
        .min(end.row.saturating_add(1));
    (first..after).filter_map(move |index| {
        let row = &galley.rows[index];
        let left = if index == start.row {
            row.x_offset(start.column)
        } else {
            0.
        };
        let right = if index == end.row {
            row.x_offset(end.column)
        } else {
            row.size.x
                + if row.ends_with_newline {
                    row.height() * 0.5
                } else {
                    0.
                }
        };
        let x = origin.x + row.pos.x;
        let rect = Rect::from_min_max(
            pos2(x + left, origin.y + row.min_y()),
            pos2(x + right, origin.y + row.max_y()),
        )
        .intersect(clip);
        rect.is_positive()
            .then_some((rect, row.visuals.glyph_index_start != 0))
    })
}

fn paint(ui: &Ui, state: &mut Selection, galley: Arc<Galley>, origin: Pos2, clip: Rect) {
    let range = state.cursor.char_range().filter(|range| !range.is_empty());
    if let Some(range) = range {
        let weak = Arc::downgrade(&galley);
        if state
            .geometry
            .as_ref()
            .is_none_or(|geo| geo.range != range || !geo.galley.ptr_eq(&weak))
        {
            let [a, b] = range.sorted_cursors();
            state.geometry = Some(Geometry {
                galley: weak,
                range,
                start: galley.layout_from_cursor(a),
                end: galley.layout_from_cursor(b),
            });
        }
    } else {
        state.geometry = None;
    }
    let selection = ui.visuals().selection.bg_fill;
    let painter = ui.painter().with_clip_rect(clip);
    if let Some(geo) = &state.geometry {
        for (rect, _) in visible_rects(&galley, geo, origin, clip) {
            painter.rect_filled(rect, 0., selection);
        }
        painter.galley(origin, galley.clone(), ui.visuals().text_color());
        // ANSI/Find's own background mesh may cover the solid selection
        // behind it. Retain the original colors/underline, add a translucent
        // overlay on those visible rows only; do not mutate/copy the galley.
        let tint = Color32::from_rgba_unmultiplied(selection.r(), selection.g(), selection.b(), 90);
        for (rect, has_background) in visible_rects(&galley, geo, origin, clip) {
            if has_background {
                painter.rect_filled(rect, 0., tint);
            }
        }
    } else {
        painter.galley(origin, galley, ui.visuals().text_color());
    }
}

fn queued_owner_loss(actions: &[Action]) -> bool {
    actions.iter().any(|action| {
        if matches!(
            action,
            Action::PageLargeFile(
                _,
                crate::presentation::LargePageAction::Shift { .. }
                    | crate::presentation::LargePageAction::Remember { .. }
            ) | Action::PageLog(
                _,
                crate::presentation::LargePageAction::Shift { .. }
                    | crate::presentation::LargePageAction::Remember { .. }
            )
        ) {
            return false;
        }
        matches!(
            action,
            Action::Escape
                | Action::NextFile
                | Action::PreviousFile
                | Action::OpenFile(_)
                | Action::OpenFileAt(..)
                | Action::CloseFile(_)
                | Action::CloseFileGroup(..)
                | Action::CloseFocusedContent
                | Action::SelectRoot(_)
                | Action::OpenLog(..)
                | Action::ActivateLog(_)
                | Action::CloseLog(_)
                | Action::SelectLog(..)
                | Action::PageLog(..)
                | Action::PageLargeFile(..)
                | Action::ResolveLargeFile(..)
                | Action::OpenEconomicFile(_)
                | Action::ManageProjects
                | Action::OpenSearch
                | Action::OpenSettings
                | Action::OpenRunSettings(_)
                | Action::OpenMaterials(_)
                | Action::OpenPluginDependencies(_)
                | Action::RunServer(_)
                | Action::RerunServer(..)
                | Action::ShowServerConsole(_)
                | Action::ToggleMenu
                | Action::CloseMenu
                | Action::ShowSwitcher(_)
                | Action::ConfirmSwitcher
                | Action::ChooseSwitcher(_)
                | Action::FocusPanel(_)
                | Action::TogglePanel(_)
                | Action::ActivatePanel(_)
                | Action::HidePanel(_)
                | Action::HideActivePanel
                | Action::ToggleAllPanels
                | Action::TogglePanelMaximized(_)
                | Action::Window(
                    crate::presentation::WindowAction::Close
                        | crate::presentation::WindowAction::Minimize
                )
        )
    })
}

pub(in crate::ui) fn show(
    ui: &mut Ui,
    viewport: Rect,
    margin: Margin,
    page: &ReadOnlyPage<'_>,
    galley: Arc<Galley>,
    jumped: bool,
    actions: &mut Vec<Action>,
) {
    let (origin, galley, response) = egui::Label::new(galley)
        .wrap_mode(egui::TextWrapMode::Extend)
        .selectable(true)
        .layout_in_ui(ui);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::accesskit::Role::Label, ui.is_enabled(), galley.text())
    });
    let clip = ui.clip_rect();
    let max = max_offset(&galley, viewport, margin);
    let ctx = ui.ctx();
    let frame = ctx.cumulative_frame_nr();
    let mut state = ctx
        .data(|d| d.get_temp::<Selection>(state_id()))
        .filter(|s| frame.saturating_sub(s.frame) <= 1)
        .and_then(|mut s| (s.owner.matches(page) || s.rebase(page, &galley)).then_some(s))
        .unwrap_or_else(|| Selection::new(page, frame));
    state.frame = frame;
    let (focused, visible, down, press, released, other_button, gone, escape, shift, pointer, now) = ui.input(|input| (
        input.focused, input.viewport().visible() != Some(false) && !input.viewport().minimized.unwrap_or(false),
        input.pointer.primary_down(), input.events.iter().rev().find_map(|e| match e {
            Event::PointerButton { pos, pressed: true, button: egui::PointerButton::Primary, .. } => Some(*pos), _ => None,
        }), input.pointer.primary_released(),
        input.events.iter().any(|e| matches!(e, Event::PointerButton { pressed: true, button, .. } if *button != egui::PointerButton::Primary)),
        input.events.iter().any(|e| matches!(e, Event::PointerGone | Event::WindowFocused(false))),
        input.key_pressed(egui::Key::Escape), input.modifiers.shift, input.pointer.hover_pos(), input.time,
    ));
    let enabled = ui.is_enabled()
        && clip.is_positive()
        && focused
        && visible
        && !page.busy
        && !jumped
        && !queued_owner_loss(actions)
        && !egui::Popup::is_any_open(ctx);
    let from_global = ctx
        .layer_transform_to_global(ui.layer_id())
        .unwrap_or_default()
        .inverse();
    let pointer = pointer.map(|p| from_global * p);
    let press = press.map(|p| from_global * p);
    let is_scrollbar = |p| page.generation.is_none() && scrollbar_press(p, clip, max);
    let started = enabled
        && ctx.current_pass_index() == 0
        && !other_button
        && !gone
        && !escape
        && (response.is_pointer_button_down_on()
            || response.clicked_by(egui::PointerButton::Primary))
        && press.is_some_and(|p| clip.contains(p) && response.rect.contains(p) && !is_scrollbar(p));
    if started {
        let p = press.unwrap();
        let raw = galley.cursor_from_pos(p - origin);
        let changed = state
            .cursor
            .pointer_interaction(ui, &response, raw, &galley, false);
        // A press/release can be coalesced with an outside move; never borrow
        // another widget's previous anchor when the label owns the press.
        if !changed {
            if shift && let Some(mut range) = state.cursor.char_range() {
                range.primary = raw;
                state.cursor.set_char_range(Some(range));
            } else {
                state.cursor = TextCursorState::from(CCursorRange::one(raw));
            }
        }
        ctx.plugin::<LabelSelectionState>().lock().clear_selection();
        ctx.memory_mut(|mem| mem.request_focus(page.widget));
        if !page.editor_active {
            actions.push(Action::FocusEditor);
        }
        if down && !released && response.sense.senses_drag() {
            state.drag = Some(Drag {
                lead: state.cursor.char_range().map_or(raw, |range| range.primary),
                clip,
                galley: Arc::downgrade(&galley),
                pointer: p,
                moved: false,
                timer: Timer::default(),
            });
        }
    }
    // Egui снимает фокус отдельного owner по завершённому клику на
    // перекрывающем его Label (SurrenderFocusOn::Clicks). На отдельных
    // кадрах press/release восстанавливаем только доказанную свою цель.
    let completed_click = enabled
        && ctx.current_pass_index() == 0
        && released
        && !other_button
        && !gone
        && !escape
        && response.clicked_by(egui::PointerButton::Primary)
        && ctx.memory(|m| {
            m.focused()
                .is_none_or(|id| id == page.widget || id == response.id)
        })
        && state.drag.as_ref().is_some_and(|drag| {
            !drag.moved && drag.clip == clip && drag.galley.ptr_eq(&Arc::downgrade(&galley))
        })
        && pointer
            .is_some_and(|p| clip.contains(p) && response.rect.contains(p) && !is_scrollbar(p));
    if completed_click && !started {
        ctx.memory_mut(|mem| mem.request_focus(page.widget));
        if !page.editor_active {
            actions.push(Action::FocusEditor);
        }
    }
    let owns = enabled
        && (page.editor_active || started || completed_click)
        && ctx.memory(|m| m.has_focus(page.widget));
    if escape {
        state.clear();
    } else if !owns || gone || other_button {
        state.cancel_drag(true);
    } else if released || !down {
        let was_dragging = state.drag.as_ref().is_some_and(|drag| drag.moved);
        // On release the last timed/raw lead is authoritative. A normal
        // double/triple click still uses egui's exact word/line semantics.
        state.cancel_drag(false);
        if ctx.current_pass_index() == 0
            && !started
            && !was_dragging
            && (response.double_clicked() || response.triple_clicked())
            && let Some(p) =
                pointer.filter(|p| clip.contains(*p) && !scrollbar_press(*p, clip, max))
        {
            let raw = galley.cursor_from_pos(p - origin);
            state
                .cursor
                .pointer_interaction(ui, &response, raw, &galley, false);
        }
    } else if let (Some(mut drag), Some(p)) = (state.drag.take(), pointer)
        && response.is_pointer_button_down_on()
        && drag.clip == clip
        && drag.galley.ptr_eq(&Arc::downgrade(&galley))
    {
        ctx.set_cursor_icon(CursorIcon::Text);
        drag.moved |= response.dragged_by(egui::PointerButton::Primary);
        let raw = overflow(p, clip);
        let active = [drag.timer.direction(0), drag.timer.direction(1)];
        let [dx, dy] = axes(raw, active, drag.lead, &galley, viewport, max);
        drag.timer.update(dx, dy, now);
        if drag.timer.active() {
            let step = drag.timer.tick(now, ctx.current_pass_index() == 0);
            if step.x != 0 || step.y != 0 {
                let next = advance(&galley, drag.lead, step.x, step.y);
                if next != drag.lead {
                    state
                        .cursor
                        .pointer_interaction(ui, &response, next, &galley, true);
                    drag.lead = accepted_lead(&mut state.cursor, drag.lead, next);
                    drag.moved = true;
                    reveal(ui, &galley, drag.lead, origin, clip, viewport, max);
                }
            }
            // Stop exhausted axes immediately, rather than scheduling an
            // additional timer wake at the page boundary.
            let active = [drag.timer.direction(0), drag.timer.direction(1)];
            let [still_x, still_y] = axes(raw, active, drag.lead, &galley, viewport, max);
            drag.timer.update(still_x, still_y, now);
            if drag.timer.active()
                && let Some(delay) = step.repaint
            {
                ctx.request_repaint_after(delay);
            }
        } else if p != drag.pointer {
            // No timer at EOF/BOF; genuine pointer movement may select the
            // nearest page boundary. An idle/release frame may not do so.
            let next = galley.cursor_from_pos(p - origin);
            state
                .cursor
                .pointer_interaction(ui, &response, next, &galley, true);
            drag.lead = accepted_lead(&mut state.cursor, drag.lead, next);
        }
        drag.pointer = p;
        state.drag = Some(drag);
    } else {
        state.cancel_drag(false);
    }
    if response.hovered() && enabled {
        ctx.set_cursor_icon(CursorIcon::Text);
    }
    if owns && state.drag.is_none() {
        keyboard(
            ui,
            &mut state,
            &galley,
            response.id,
            page.generation.is_some(),
        );
        let range = state.cursor.char_range();
        if !down && range != state.settled {
            state.settled = range;
            if let Some(range) = range.filter(|range| !range.is_empty()) {
                ctx.send_cmd(egui::OutputCommand::TextSelectionSettled(select_text(
                    &galley, range,
                )));
            }
        }
    }
    state.remember(page);
    paint(ui, &mut state, galley, origin, clip);
    ctx.data_mut(|d| d.insert_temp(state_id(), state));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_click_and_double_click_keep_read_only_clipboard_owner() {
        use egui::{Context, Modifiers, OutputCommand, PointerButton, RawInput, Sense, TextEdit};
        use std::cell::{Cell, RefCell};

        let ctx = Context::default();
        let owner = Id::unique("read-only-click-owner");
        let field = owner.with("find-query");
        let text: Arc<str> = Arc::from("FIRST βγ пример\nSECOND Unicode Ω\n");
        let pos = Cell::new(Pos2::ZERO);
        let cache: RefCell<Option<Arc<Galley>>> = RefCell::new(None);
        let query = RefCell::new(String::from("Find query"));
        let generation = Cell::new(1);
        let competing_focus = Cell::new(false);
        let run = |time, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 300.))),
                    events,
                    time: Some(time),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    // Та же раздельная регистрация Find-owner и кликабельного Label,
                    // что в continuous_text; отдельное поле не принадлежит тексту.
                    ui.interact(ui.max_rect(), owner, Sense::focusable_noninteractive());
                    ui.add(TextEdit::singleline(&mut *query.borrow_mut()).id(field));
                    if competing_focus.get() {
                        // Find вправе получить фокус в том же кадре отпускания.
                        ui.memory_mut(|m| m.request_focus(field));
                    }
                    let galley = cache
                        .borrow_mut()
                        .get_or_insert_with(|| {
                            ui.fonts_mut(|fonts| {
                                fonts.layout_no_wrap(
                                    text.to_string(),
                                    FontId::monospace(14.),
                                    Color32::WHITE,
                                )
                            })
                        })
                        .clone();
                    pos.set(
                        ui.available_rect_before_wrap().min
                            + galley.pos_from_cursor(CCursor::new(2)).center().to_vec2(),
                    );
                    let page = ReadOnlyPage {
                        widget: owner,
                        offset: 0,
                        visible: &text,
                        end: text.len() as u64,
                        map: None,
                        projected: true,
                        editor_active: true,
                        busy: false,
                        generation: Some(generation.get()),
                    };
                    let viewport = ui.available_rect_before_wrap();
                    show(
                        ui,
                        viewport,
                        Margin::ZERO,
                        &page,
                        galley,
                        false,
                        &mut Vec::new(),
                    );
                },
            )
        };
        let copy = |output: &egui::FullOutput| {
            output
                .platform_output
                .commands
                .iter()
                .filter_map(|command| match command {
                    OutputCommand::CopyText(text) => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND | Modifiers::CTRL,
        };
        let click = |time: f64| {
            let p = pos.get();
            let button = |pressed| Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            run(time, vec![Event::PointerMoved(p), button(true)]).drop_without_applying_deltas();
            run(time + 0.04, vec![button(false)]).drop_without_applying_deltas();
        };
        let range = || {
            ctx.data(|d| {
                d.get_temp::<Selection>(state_id())
                    .unwrap()
                    .cursor
                    .char_range()
            })
        };
        run(0., vec![]).drop_without_applying_deltas();
        click(0.1);
        assert!(ctx.memory(|m| m.has_focus(owner)));
        let output = run(0.2, vec![Event::Copy]);
        assert!(
            copy(&output).is_empty(),
            "пустой диапазон не меняет clipboard"
        );
        output.drop_without_applying_deltas();
        run(0.3, vec![key(egui::Key::A)]).drop_without_applying_deltas();
        let selected = range().unwrap();
        let output = run(0.4, vec![Event::Copy]);
        assert_eq!(copy(&output), [text.to_string()]);
        assert_eq!(range(), Some(selected));
        output.drop_without_applying_deltas();
        // После двух обычных release egui выбирает слово и оставляет owner.
        click(1.0);
        click(1.15);
        assert!(ctx.memory(|m| m.has_focus(owner)));
        let selected = range().unwrap();
        assert_eq!(selected.slice_str(text.as_ref()), "FIRST");
        let output = run(1.4, vec![key(egui::Key::C)]);
        assert_eq!(copy(&output), ["FIRST"]);
        assert_eq!(range(), Some(selected));
        output.drop_without_applying_deltas();
        // Find получает законный фокус именно в кадре отпускания предыдущего
        // клика по тексту. Восстановление owner не перехватывает его.
        let p = pos.get();
        let button = |pressed| Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        run(2.0, vec![Event::PointerMoved(p), button(true)]).drop_without_applying_deltas();
        competing_focus.set(true);
        run(2.04, vec![button(false)]).drop_without_applying_deltas();
        assert!(ctx.memory(|m| m.has_focus(field)));
        competing_focus.set(false);
        // Find сам копирует своё поле; старый viewer не захватывает ввод.
        run(2.1, vec![key(egui::Key::A)]).drop_without_applying_deltas();
        let output = run(2.2, vec![Event::Copy]);
        assert_eq!(copy(&output), ["Find query"]);
        output.drop_without_applying_deltas();
        // Тот же widget с новой ревизией потока не наследует выделение.
        generation.set(2);
        ctx.memory_mut(|m| m.request_focus(owner));
        let output = run(2.3, vec![Event::Copy]);
        assert!(copy(&output).is_empty());
        output.drop_without_applying_deltas();
    }

    #[test]
    fn visual_steps_preserve_unicode_anchor_and_clamp_page() {
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let galley = ui.fonts_mut(|fonts| {
                fonts.layout_no_wrap(
                    "aβc\nxy\nlast".into(),
                    FontId::monospace(14.),
                    Color32::WHITE,
                )
            });
            // One visual row down: same column rather than pointer/viewport edge.
            let anchor = CCursor::new(1);
            let down = advance(&galley, anchor, 0, 1);
            assert_eq!(down.index.0, 5);
            let range = CCursorRange::two(anchor, down);
            assert_eq!(select_text(&galley, range), "βc\nx");
            // Right overflow cannot wrap from short row into another line.
            let right = advance(&galley, down, 500, 0);
            assert_eq!(right.index.0, 6);
            assert_eq!(advance(&galley, right, 1, 0), right);
            assert_eq!(advance(&galley, down, 0, 9), galley.end());
            let viewport = Rect::from_min_size(pos2(0., 10.), vec2(20., 10.));
            assert_eq!(
                axes([0, 25], [0, 0], anchor, &galley, viewport, vec2(100., 100.)),
                [0, 25]
            );
            assert_eq!(
                axes(
                    [0, 25],
                    [0, 1],
                    galley.end(),
                    &galley,
                    viewport,
                    vec2(100., 100.)
                ),
                [0, 0]
            );
            assert_eq!(
                axes(
                    [0, -25],
                    [0, 0],
                    anchor,
                    &galley,
                    viewport.translate(vec2(0., -10.)),
                    vec2(100., 100.)
                ),
                [0, 0]
            );
            assert_eq!(
                axes(
                    [0, 25],
                    [0, 0],
                    anchor,
                    &galley,
                    viewport.translate(vec2(0., 90.)),
                    vec2(100., 100.)
                ),
                [0, 0]
            );
            assert_eq!(
                axes(
                    [0, 25],
                    [0, 1],
                    anchor,
                    &galley,
                    viewport.translate(vec2(0., 90.)),
                    vec2(100., 100.)
                ),
                [0, 25]
            );
            // A word/line reversal changes only selection orientation, not its
            // anchor range, so the next timer tick can leave the pinned unit.
            let mut cursor =
                TextCursorState::from(CCursorRange::two(CCursor::new(1), CCursor::new(3)));
            let accepted = accepted_lead(&mut cursor, CCursor::new(3), CCursor::new(2));
            assert_eq!(accepted.index.0, 1);
            assert_eq!(
                cursor
                    .char_range()
                    .unwrap()
                    .sorted_cursors()
                    .map(|c| c.index.0),
                [1, 3]
            );
            // Copy includes only the real text, not the virtual EOF margin.
            assert_eq!(
                select_text(&galley, CCursorRange::select_all(&galley)),
                "aβc\nxy\nlast"
            );
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn reveal_context_and_selection_paints_only_visible_rows() {
        assert_eq!(relative_axis(10., 20., 0., 100., 5.), 0.);
        assert_eq!(relative_axis(95., 100., 0., 100., 5.), 5.);
        assert_eq!(relative_axis(0., 5., 0., 100., 5.), -5.);
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let galley = ui.fonts_mut(|fonts| {
                fonts.layout_no_wrap(
                    "one\ntwo\nthree\nfour\n".into(),
                    FontId::monospace(14.),
                    Color32::WHITE,
                )
            });
            let range = CCursorRange::select_all(&galley);
            let geometry = Geometry {
                galley: Arc::downgrade(&galley),
                range,
                start: galley.layout_from_cursor(range.sorted_cursors()[0]),
                end: galley.layout_from_cursor(range.sorted_cursors()[1]),
            };
            let clip = Rect::from_min_max(
                pos2(0., galley.rows[1].min_y() + 1.),
                pos2(100., galley.rows[1].max_y() - 1.),
            );
            let visible: Vec<_> = visible_rects(&galley, &geometry, Pos2::ZERO, clip).collect();
            assert_eq!(visible.len(), 1);
            assert!(clip.contains_rect(visible[0].0));
            let max = vec2(100., 100.);
            assert!(scrollbar_press(
                pos2(99., 10.),
                Rect::from_min_size(Pos2::ZERO, vec2(100., 100.)),
                max
            ));
            assert!(!scrollbar_press(
                pos2(50., 10.),
                Rect::from_min_size(Pos2::ZERO, vec2(100., 100.)),
                max
            ));
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn page_owner_does_not_transfer_selection_to_equal_reopened_text() {
        let old: Arc<str> = Arc::from("same page");
        let new: Arc<str> = Arc::from("same page");
        fn page(visible: &Arc<str>) -> ReadOnlyPage<'_> {
            ReadOnlyPage {
                widget: Id::unique("page"),
                offset: 0,
                visible,
                end: visible.len() as u64,
                map: None,
                projected: false,
                editor_active: true,
                busy: false,
                generation: None,
            }
        }
        let owner = Owner::new(&page(&old));
        assert!(owner.matches(&page(&old)));
        assert!(!owner.matches(&page(&new)));
    }

    #[test]
    fn scrollbar_stops_only_its_own_drag_and_preserves_canonical_range() {
        let ctx = egui::Context::default();
        let visible: Arc<str> = Arc::from("aβc\nd");
        let page = ReadOnlyPage {
            widget: Id::unique("economic-scrollbar-owner"),
            offset: 100,
            visible: &visible,
            end: 100 + visible.len() as u64,
            map: None,
            projected: false,
            editor_active: true,
            busy: false,
            generation: Some(5),
        };
        let mut state = Selection::new(&page, 1);
        let range = CCursorRange::two(CCursor::new(1), CCursor::new(3));
        state.cursor.set_char_range(Some(range));
        state.remember(&page);
        let mut timer = Timer::default();
        timer.update(10, -10, 0.);
        state.drag = Some(Drag {
            lead: range.primary,
            clip: Rect::NOTHING,
            galley: Weak::new(),
            pointer: Pos2::ZERO,
            moved: true,
            timer,
        });
        ctx.data_mut(|d| d.insert_temp(state_id(), state));
        stop_drag(&ctx, Id::unique("different-owner"));
        assert!(ctx.data(|d| d.get_temp::<Selection>(state_id()).unwrap().drag.is_some()));
        stop_drag(&ctx, page.widget);
        let state = ctx.data(|d| d.get_temp::<Selection>(state_id()).unwrap());
        assert!(state.drag.is_none());
        assert_eq!(state.cursor.char_range(), Some(range));
        assert_eq!(state.settled, Some(range));
        assert_eq!(state.canonical.unwrap().1.range(), 101..104);
    }

    #[test]
    fn held_pointer_advances_only_on_timer_and_release_does_not_jump() {
        use eframe::egui::{Modifiers, PointerButton, RawInput, ScrollArea, Sense};
        use std::cell::{Cell, RefCell};
        let ctx = egui::Context::default();
        let widget = Id::unique("read-only-test");
        let visible: Arc<str> = Arc::from("aβc\n".repeat(80));
        let press = Cell::new(Pos2::ZERO);
        let beyond = Cell::new(Pos2::ZERO);
        let cached: RefCell<Option<Arc<Galley>>> = RefCell::new(None);
        let run = |time, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(240., 180.))),
                    events,
                    time: Some(time),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    // The normal shared page's Find widget is the keyboard owner.
                    ui.interact(ui.max_rect(), widget, Sense::focusable_noninteractive());
                    let margin = Margin::ZERO;
                    let galley = cached
                        .borrow_mut()
                        .get_or_insert_with(|| {
                            ui.fonts_mut(|fonts| {
                                fonts.layout_no_wrap(
                                    visible.to_string(),
                                    FontId::monospace(14.),
                                    Color32::WHITE,
                                )
                            })
                        })
                        .clone();
                    let page = ReadOnlyPage {
                        widget,
                        offset: 0,
                        visible: &visible,
                        end: visible.len() as u64,
                        map: None,
                        projected: false,
                        editor_active: true,
                        busy: false,
                        generation: None,
                    };
                    ScrollArea::both()
                        .id_salt("test-viewport")
                        .max_width(180.)
                        .max_height(90.)
                        .auto_shrink([false, false])
                        .content_margin(margin)
                        .show_viewport(ui, |ui, viewport| {
                            if time == 0. {
                                let clip = ui.clip_rect();
                                press.set(ui.available_rect_before_wrap().min + vec2(3., 6.));
                                beyond.set(pos2(press.get().x, clip.bottom() + 40.));
                            }
                            show(ui, viewport, margin, &page, galley, false, &mut Vec::new());
                        });
                },
            )
        };
        run(0., vec![]).drop_without_applying_deltas();
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        run(
            0.01,
            vec![Event::PointerMoved(press.get()), button(press.get(), true)],
        )
        .drop_without_applying_deltas();
        let state = || ctx.data(|d| d.get_temp::<Selection>(state_id()).unwrap());
        let anchor = state().cursor.char_range().unwrap().secondary;
        assert!(state().drag.is_some());
        run(0.02, vec![Event::PointerMoved(beyond.get())]).drop_without_applying_deltas();
        assert_eq!(state().cursor.char_range().unwrap().primary, anchor);
        assert!(state().drag.unwrap().timer.active());
        run(0.15, vec![]).drop_without_applying_deltas();
        let advanced = state().cursor.char_range().unwrap();
        assert_eq!(advanced.secondary, anchor);
        assert!(advanced.primary.index > anchor.index && advanced.primary.index.0 < 24);
        run(0.16, vec![button(beyond.get(), false)]).drop_without_applying_deltas();
        assert_eq!(state().cursor.char_range().unwrap(), advanced);
        assert!(state().drag.is_none());
        let copy = run(0.25, vec![Event::Copy]);
        assert!(copy.platform_output.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == advanced.slice_str(&visible))));
        copy.drop_without_applying_deltas();
        assert_eq!(state().cursor.char_range().unwrap(), advanced);
        assert!(state().drag.is_none());
    }
}

/// Current canonical selection and outside-drag direction of a continuous
/// viewer only. A changed/reopened stream never inherits a prior range.
pub(in crate::ui) fn continuous_selection(
    ctx: &egui::Context,
    page: &ReadOnlyPage<'_>,
) -> (Option<std::ops::Range<u64>>, i32) {
    let Some(state) = ctx
        .data(|d| d.get_temp::<Selection>(state_id()))
        .filter(|s| s.owner.same_stream(page))
    else {
        return (None, 0);
    };
    let range = state
        .canonical
        .map(|(_, a)| a.range())
        .filter(|r| !r.is_empty());
    let direction = state
        .drag
        .as_ref()
        .map_or(0, |d| overflow(d.pointer, d.clip)[1].signum());
    (range, direction)
}

pub(in crate::ui) fn continuous_selection_survives(
    ctx: &egui::Context,
    page: &ReadOnlyPage<'_>,
) -> bool {
    ctx.data(|d| d.get_temp::<Selection>(state_id()))
        .filter(|s| s.owner.same_stream(page))
        .is_none_or(|s| {
            s.canonical.is_none_or(|(old, absolute)| {
                old.is_empty() || s.verified_range(page, old, absolute).is_some()
            })
        })
}

#[cfg(test)]
mod continuity_tests {
    use super::*;
    #[test]
    fn projected_range_rejects_changed_visible_overlap_even_when_coordinates_match() {
        let old: Arc<str> = Arc::from("first");
        let changed: Arc<str> = Arc::from("other");
        let page = ReadOnlyPage {
            widget: Id::unique("log-proof"),
            offset: 100,
            end: 105,
            visible: &old,
            map: None,
            projected: true,
            editor_active: true,
            busy: false,
            generation: Some(1),
        };
        let mut state = Selection::new(&page, 1);
        let range = CCursorRange::two(CCursor::new(0), CCursor::new(5));
        state.cursor.set_char_range(Some(range));
        state.remember(&page);
        let (_, canonical) = state.canonical.unwrap();
        assert_eq!(state.verified_range(&page, range, canonical), Some(range));
        let changed = ReadOnlyPage {
            visible: &changed,
            ..page
        };
        assert!(state.verified_range(&changed, range, canonical).is_none());
    }

    #[test]
    fn canonical_selection_maps_over_prepend_and_refuses_evicted_endpoint() {
        let old: Arc<str> = Arc::from("β🚀\r\nlast");
        let new: Arc<str> = Arc::from("first\nβ🚀\r\nlast\nnew");
        let page = ReadOnlyPage {
            widget: Id::unique("stream"),
            offset: 106,
            visible: &old,
            end: 106 + old.len() as u64,
            map: None,
            projected: false,
            editor_active: true,
            busy: false,
            generation: Some(1),
        };
        let range = CCursorRange::two(CCursor::new(0), CCursor::new(2));
        let exact = Canonical::from_range(&page, range);
        let prepended = ReadOnlyPage {
            offset: 100,
            visible: &new,
            end: 100 + new.len() as u64,
            ..page
        };
        let mapped = exact.into_range(&prepended).unwrap();
        assert_eq!(mapped.slice_str(&new), "β🚀");
        let evicted = ReadOnlyPage {
            offset: 107,
            end: 107 + new.len() as u64,
            visible: &new,
            ..prepended
        };
        assert!(exact.into_range(&evicted).is_none());
    }
}
