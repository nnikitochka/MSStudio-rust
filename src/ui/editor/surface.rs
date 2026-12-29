//! Ввод виртуальной поверхности редактора. GUI передаёт команды
//! владельцу документа, а не хранит текст, undo или рабочую копию.

use eframe::egui::{
    Context, CursorIcon, Event, IMEPurpose, Id, ImeEvent, Key, PointerButton, Pos2, Rect, Response,
    Ui, Vec2, output::IMEOutput, pos2, vec2,
};

use crate::{
    localization::Key as Label,
    presentation::{Action, EditorBatch, EditorDocument, EditorInput, EditorModel, WindowAction},
    theme::{EditorPalette, metrics},
    workspace::{EditorMove, FileId},
};

use super::{
    caret, color,
    keyboard_commands::key_command,
    markdown,
    viewport::{CONTENT_TOP, VisualLine, caret_bottom_clearance, max_scroll_y},
};

mod dispatch;
mod input_owner;
mod row_interactions;

pub(in crate::ui) use input_owner::{
    advance_composition, completion_prefix_has_input, composition_active, has_document_input,
    invalidate_composition, loses_input_owner, release_inactive, release_widget,
    take_prepaint_input, take_prepaint_prefix, takes_escape, typing_has_owner, widget_id,
};
pub(super) use input_owner::{pointer_captured, release_inactive_in_context, request_editor_focus};

mod comment_link;
mod composition;
pub(in crate::ui::editor) mod composition_projection;
pub(super) mod find_input;
mod pointer;
mod primary_paste;
mod selection_rows;
mod text_drag;
mod timed_selection;
pub(in crate::ui) mod vertical;

use pointer::{Gesture, Hit, PointerHit, PointerKind};

const MAX_PLATFORM_EVENTS: usize = 4096;

#[derive(Clone, Copy)]
struct TaskPress {
    revision: msstudio::editor_engine::Revision,
    at: usize,
    expected: char,
    position: Pos2,
}
#[derive(Clone)]
struct Interaction {
    owner: Id,
    frame: u64,
    caret: usize,
    revision: msstudio::editor_engine::Revision,
    gesture: Gesture,
    folds: Option<std::sync::Weak<msstudio::folding::FoldProjection>>,
    text_drag: Option<text_drag::Drag>,
    task_press: Option<TaskPress>,
    comment_link: comment_link::LinkGesture,
    vertical_goal: Option<vertical::Goal>,
    editable: bool,
    skip_reveal: bool,
    timer_reveal: Option<(
        msstudio::editor_engine::Revision,
        msstudio::editor_engine::Selection,
        Rect,
    )>,
    preedit: composition::Preview,
    preedit_active: bool,
    logical_focus: bool,
    editing_focus: bool,
    owned_last_frame: bool,
    invalid_ime_commit: bool,
    interrupt_ime_next: bool,
    composition_revision: Option<msstudio::editor_engine::Revision>,
    projected: Option<(
        msstudio::editor_engine::Revision,
        msstudio::editor_engine::Selection,
    )>,
    projection_dirty: bool,
    discard_projection_wheel: bool,
    owns_composition: bool,
}

impl Interaction {
    fn lookup(ctx: &Context, owner: Id) -> Option<Self> {
        Self::previous(ctx).filter(|previous| {
            previous.owner == owner && ctx.cumulative_frame_nr().saturating_sub(previous.frame) <= 1
        })
    }

    fn previous(ctx: &Context) -> Option<Self> {
        ctx.data(|data| data.get_temp::<Self>(Id::unique("document-editor-interaction")))
    }

    fn cancel_composition(&mut self) -> bool {
        let had_composition = self.owns_composition;
        self.invalid_ime_commit |= had_composition;
        self.owns_composition = false;
        self.preedit_active = false;
        self.preedit.clear();
        self.composition_revision = None;
        had_composition
    }

    fn captures_pointer(&self, document: &crate::presentation::BufferView) -> bool {
        self.text_drag
            .as_ref()
            .is_some_and(|drag| drag.matches(document))
            || self.comment_link.held(document.revision)
            || self
                .task_press
                .is_some_and(|p| p.revision == document.revision)
    }

    fn store(self, ctx: &Context) {
        ctx.data_mut(|data| data.insert_temp(Id::unique("document-editor-interaction"), self));
    }
}

/// На кадр держим только несколько точек hit test, не дополнительную
/// раскладку или текст. События остаются в своём исходном порядке.
pub(super) struct Surface<'a> {
    active: &'a EditorDocument,
    typography: super::typography::Typography,
    state: Interaction,
    old_caret: usize,
    skip_reveal: bool,
    timer_reveal: bool,
    scroll_bounds: Option<SelectionBounds>,
    hover_selected: bool,
    pointer: Vec<PointerHit>,
    primary_paste: Option<primary_paste::Paste>,
    fills: Vec<selection_rows::Fill>,
    markdown: Option<markdown::View>,
    task_toggle: Option<(usize, char)>,
    markdown_geometry: Option<std::sync::Arc<std::sync::Mutex<markdown::Geometry>>>,
    caret_rect: Option<(Rect, f32)>,
    completion_anchor: Option<Rect>,
    focused_overlays: [Option<Rect>; 2],
    composition_row: Option<composition::Row>,
    projection: Option<composition_projection::Projection>,
    preview_rendered: Option<composition::Preview>,
    projecting: bool,
    projection_changed: bool,
    projection_started: bool,
    restore_projection: bool,
    reveal_projection_exit: bool,
    projection_cursor: Option<Rect>,
    enabled: bool,
    focused: bool,
    viewport_rect: Rect,
    sticky_bottom: Option<f32>,
    previous_owner: bool,
    prepaint_activity: bool,
    revision_changed: bool,
    overflow: bool,
    interrupt_previous: bool,
}

#[derive(Clone, Copy)]
struct SelectionBounds {
    viewport: Rect,
    offset: Vec2,
    maximum: Vec2,
    cell_width: f32,
}

fn selection_event_is_ambiguous(event: &Event, composing: bool) -> bool {
    if !composing
        && matches!(
            event, Event::Ime(ImeEvent::Preedit { text, .. } | ImeEvent::Commit(text)) if text.is_empty()
        )
    {
        return false;
    }
    !matches!(
        event,
        Event::PointerMoved(_)
            | Event::MouseMoved(_)
            | Event::ModifiersChanged(_)
            | Event::PointerButton {
                button: PointerButton::Primary,
                ..
            }
            | Event::Key { pressed: false, .. }
            | Event::WindowFocused(true)
    )
}

impl<'a> Surface<'a> {
    pub(super) fn new(
        ui: &Ui,
        active: &'a EditorDocument,
        owner: Id,
        document_rect: Rect,
        viewport_rect: Rect,
        editor_active: bool,
        field_focus: bool,
    ) -> Option<Self> {
        let model = active.editor_buffer.as_ref()?;
        let caret = model.displayed_caret;
        let saved = Interaction::previous(ui.ctx());
        let use_previous = saved.as_ref().is_some_and(|previous| {
            previous.owner == owner
                && ui
                    .ctx()
                    .cumulative_frame_nr()
                    .saturating_sub(previous.frame)
                    <= 1
        });
        let previous_owner =
            use_previous && saved.as_ref().is_some_and(|state| state.owned_last_frame);
        let interrupt_previous = !use_previous
            && saved
                .as_ref()
                .is_some_and(|state| state.owns_composition || state.invalid_ime_commit);
        let discard_projection_wheel = saved
            .as_ref()
            .is_some_and(|state| state.projected.is_some() || state.discard_projection_wheel);
        let mut state = saved
            .filter(|_| use_previous)
            .unwrap_or_else(|| Interaction {
                owner,
                frame: ui.ctx().cumulative_frame_nr(),
                caret,
                revision: model.revision,
                gesture: Gesture::default(),
                folds: None,
                text_drag: None,
                task_press: None,
                comment_link: comment_link::LinkGesture::default(),
                vertical_goal: None,
                editable: active.editable,
                skip_reveal: false,
                timer_reveal: None,
                preedit: composition::Preview::default(),
                preedit_active: false,
                logical_focus: editor_active,
                editing_focus: editor_active,
                owned_last_frame: false,
                invalid_ime_commit: interrupt_previous,
                interrupt_ime_next: false,
                composition_revision: None,
                projected: None,
                projection_dirty: false,
                discard_projection_wheel,
                owns_composition: false,
            });
        let mut interrupt_previous =
            interrupt_previous || std::mem::take(&mut state.interrupt_ime_next);
        let folds = super::folding::projection(active).map(std::sync::Arc::downgrade);
        if !super::folding::same_projection(&state.folds, &folds) {
            // Same source revision does not imply the same pointer geometry.
            state.gesture.cancel();
            state.timer_reveal = None;
            state.text_drag = None;
            state.task_press = None;
            state.comment_link.cancel();
            state.vertical_goal = None;
            interrupt_previous |= state.cancel_composition();
            state.folds = folds;
        }
        if state.owns_composition && state.composition_revision != Some(model.revision) {
            interrupt_previous |= state.cancel_composition();
        }
        // Переход в режим чтения сохраняет диапазон, но не продолжает
        // незавершённый захват текста, ссылку или набор с прошлым правом.
        if state.editable != active.editable {
            state.gesture.cancel();
            state.comment_link.cancel();
            state.text_drag = None;
            state.vertical_goal = None;
            state.cancel_composition();
            state.editable = active.editable;
        }
        if state
            .task_press
            .is_some_and(|p| p.revision != model.revision)
            || !active.editable
        {
            state.task_press = None;
        }
        state.gesture.reconcile(model.revision);
        let expected_reveal = state.timer_reveal.take();
        if expected_reveal
            .is_some_and(|expected| expected != (model.revision, model.primary, viewport_rect))
        {
            state.gesture.cancel();
        }
        if state.gesture.dragging()
            && ui.input(|input| {
                (state.gesture.timer_active()
                    && input
                        .raw
                        .events
                        .iter()
                        .any(|e| selection_event_is_ambiguous(e, state.owns_composition)))
                    || input.raw.events.iter().any(|e| {
                        matches!(
                            e,
                            Event::PointerGone
                                | Event::WindowFocused(false)
                                | Event::Key {
                                    key: Key::Escape,
                                    pressed: true,
                                    ..
                                }
                        )
                    })
                    || (!input.pointer.primary_down()
                        && !input.events.iter().any(|e| {
                            matches!(
                                e,
                                Event::PointerButton {
                                    button: PointerButton::Primary,
                                    pressed: false,
                                    ..
                                }
                            )
                        }))
            })
        {
            state.gesture.cancel();
        }
        state.comment_link.reconcile(model.revision);
        if state
            .text_drag
            .as_ref()
            .is_some_and(|drag| !drag.matches(model))
        {
            state.text_drag = None;
        }
        let (window_focused, pointer, overflow) = ui.input(|input| {
            let focused = input.focused && input.viewport().visible() != Some(false);
            if input.events.len() > MAX_PLATFORM_EVENTS {
                return (focused, Vec::new(), true);
            }
            let mut down = state.gesture.dragging() || state.captures_pointer(model);
            let mut hits = Vec::new();
            for event in &input.events {
                let (pos, kind) = match *event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        ..
                    } => {
                        let was_down = down;
                        down = pressed;
                        if pressed {
                            (pos, PointerKind::Press)
                        } else if was_down {
                            (pos, PointerKind::Release)
                        } else {
                            continue;
                        }
                    }
                    Event::PointerMoved(pos) if down => (pos, PointerKind::Move),
                    _ => continue,
                };
                if document_rect.contains(pos) || kind != PointerKind::Press {
                    hits.push(PointerHit {
                        pos,
                        target_pos: if kind == PointerKind::Press {
                            pos
                        } else {
                            bounded_pointer(pos, document_rect, viewport_rect)
                        },
                        kind,
                        target: None,
                        selected_text: false,
                        task: false,
                        drop_target: None,
                        link: None,
                    });
                }
            }
            if down
                && state.text_drag.is_some()
                && let Some(pos) = input.pointer.latest_pos()
            {
                hits.push(PointerHit {
                    pos,
                    target_pos: pos,
                    kind: PointerKind::Hover,
                    target: None,
                    selected_text: false,
                    task: false,
                    drop_target: None,
                    link: None,
                });
            }
            (focused, hits, false)
        });
        let enabled =
            ui.is_enabled() && window_focused && !eframe::egui::Popup::is_any_open(ui.ctx());
        let focused = enabled
            && editor_active
            && !field_focus
            && (state.editing_focus
                || !state.logical_focus
                || ui.memory(|memory| memory.has_focus(owner)));
        state.logical_focus = editor_active;
        let primary_paste = (enabled
            && active.editable
            && !overflow
            && !state.gesture.dragging()
            && !state.captures_pointer(model))
        .then(|| primary_paste::Paste::from_input(ui, viewport_rect))
        .flatten();
        if !focused || overflow {
            state.vertical_goal = None;
            state.cancel_composition();
            state.gesture.cancel();
            state.text_drag = None;
            state.comment_link.cancel();
            if !enabled || overflow {
                state.task_press = None;
            }
        }
        let timer_reveal = expected_reveal == Some((model.revision, model.primary, viewport_rect))
            && focused
            && state.gesture.dragging();
        let can_compose = super::color_preview::can_compose(ui.ctx(), active);
        if !can_compose {
            state.cancel_composition();
        }
        let previous_projection = state.projected;
        let mut preview = state.preedit.clone();
        if focused && active.editable && !overflow && can_compose {
            ui.input(|input| {
                // Только чистый пакет preedit можно показать сразу. При
                // Commit/click оставляем прежнюю проекцию до применения
                // команды Workspace, не мигая исходным содержимым.
                if input.events.iter().all(|event| {
                    matches!(
                        event,
                        Event::Ime(ImeEvent::Preedit { .. })
                            | Event::ModifiersChanged(_)
                            | Event::PointerMoved(_)
                            | Event::WindowFocused(true)
                            | Event::Key { pressed: false, .. }
                    )
                }) {
                    for event in &input.events {
                        if let Event::Ime(ImeEvent::Preedit {
                            text,
                            active_range_chars,
                        }) = event
                            && !matches!(text.as_str(), "\n" | "\r")
                        {
                            preview.update(text, active_range_chars.clone());
                        }
                    }
                }
            });
        }
        let projection_changed = std::mem::take(&mut state.projection_dirty)
            || preview != state.preedit
            || previous_projection != Some((model.revision, model.primary));
        let preview_rendered = (!preview.is_empty()).then(|| preview.clone());
        let projection = (focused && active.editable && !overflow && can_compose)
            .then(|| {
                composition_projection::Projection::new(&active.document, model.primary, preview)
            })
            .flatten();
        let projecting = projection.is_some();
        let projection_started = projecting && previous_projection.is_none();
        let restore_projection = previous_projection.is_some() && !projecting;
        if projecting {
            state.discard_projection_wheel = false;
        } else if restore_projection {
            state.discard_projection_wheel = true;
        }
        let reveal_projection_exit = restore_projection
            && previous_projection.is_some_and(|stamp| stamp != (model.revision, model.primary));
        state.projected = projecting.then_some((model.revision, model.primary));
        let old_caret = state.caret;
        let revision_changed = state.revision != model.revision;
        state.revision = model.revision;
        let frame = ui.ctx().cumulative_frame_nr();
        let prepaint = ui.ctx().data(|data| {
            data.get_temp::<(Id, u64, bool)>(Id::unique("editor-prepaint-activity"))
                .filter(|(id, at, _)| *id == owner && *at == frame)
        });
        let prepainted = prepaint.is_some();
        let skip_reveal = std::mem::take(&mut state.skip_reveal) && !prepainted;
        if let Some((_, _, reset_goal)) = prepaint {
            // Копирование не прерывает вертикальную серию: даже если
            // каретка зажата короткой строкой, оставляем исходный X.
            if reset_goal {
                state.vertical_goal = None;
            }
            // Клавиатурная навигация завершает старую серию щелчков,
            // даже если текст и его ревизия остались прежними.
            state.gesture.cancel();
        }
        state.caret = caret;
        state.frame = ui.ctx().cumulative_frame_nr();
        Some(Self {
            active,
            typography: super::typography::Typography::from_context(ui.ctx()),
            state,
            old_caret,
            skip_reveal,
            timer_reveal,
            scroll_bounds: None,
            hover_selected: false,
            pointer,
            primary_paste,
            fills: Vec::new(),
            markdown: None,
            task_toggle: None,
            markdown_geometry: None,
            caret_rect: None,
            completion_anchor: None,
            focused_overlays: [None, None],
            composition_row: None,
            projection,
            preview_rendered,
            projecting,
            projection_changed,
            projection_started,
            restore_projection,
            reveal_projection_exit,
            projection_cursor: None,
            enabled,
            focused,
            viewport_rect,
            sticky_bottom: None,
            previous_owner,
            prepaint_activity: prepaint.is_some_and(|(_, _, activity)| activity),
            revision_changed,
            overflow,
            interrupt_previous,
        })
    }

    pub(super) fn has_focus(&self) -> bool {
        self.focused
    }

    pub(super) fn draws_current_caret(&self) -> bool {
        self.focused
            && !self.projecting
            && !self.state.owns_composition
            && !self
                .state
                .text_drag
                .as_ref()
                .is_some_and(text_drag::Drag::moving)
    }

    /// Верхний плавающий индикатор принадлежит UI, а не тексту под ним.
    pub(super) fn exclude_control_presses(&mut self, bounds: Rect) {
        self.pointer
            .retain(|hit| hit.kind != PointerKind::Press || !bounds.contains(hit.pos));
        if self
            .primary_paste
            .as_ref()
            .is_some_and(|paste| paste.contains_in(bounds))
        {
            self.primary_paste = None;
        }
    }

    /// Нефокусируемый lookup связан с редактором: его мышь не является
    /// кликом по документу или уходом фокуса. События остаются для списка.
    pub(super) fn preserve_focus_for_overlay(&mut self, bounds: Rect) {
        self.exclude_control_presses(bounds);
        if let Some(slot) = self.focused_overlays.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(bounds);
        }
    }

    pub(super) fn composing(&self) -> bool {
        self.projecting || self.state.owns_composition
    }

    pub(super) fn take_projection(&mut self) -> Option<composition_projection::Projection> {
        self.projection.take()
    }

    pub(super) fn discard_projection_wheel(&mut self, ui: &Ui) {
        if self.state.discard_projection_wheel && !self.projecting {
            // egui продолжает выдавать сглаженную часть предыдущего
            // wheel и после смены ScrollArea. Она принадлежала временному
            // виду, пока не поступит новое физическое движение колеса.
            ui.input_mut(|input| {
                if input
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::MouseWheel { .. }))
                {
                    self.state.discard_projection_wheel = false;
                } else {
                    input.smooth_scroll_delta = Vec2::ZERO;
                }
            });
        }
    }

    pub(super) fn update_projection_viewport(&mut self, rect: Rect) {
        self.viewport_rect = rect;
    }

    pub(super) fn projection_changed(&self) -> bool {
        self.projection_changed
    }

    pub(super) fn projection_started(&self) -> bool {
        self.projection_started
    }

    pub(super) fn restore_projection(&self) -> bool {
        self.restore_projection
    }

    pub(super) fn reveal_projection_exit(&self) -> bool {
        self.reveal_projection_exit
    }

    pub(super) fn set_projection_cursor(&mut self, rect: Rect) {
        self.projection_cursor = Some(rect);
    }

    pub(super) fn set_projection_cursor_if_missing(&mut self, rect: Rect) {
        self.projection_cursor.get_or_insert(rect);
    }

    pub(super) fn links_current(&self) -> bool {
        self.enabled && !self.composing() && self.active.document.analysis().is_some()
    }

    pub(super) fn needs_reveal(&self) -> bool {
        self.focused
            && self.state.caret != self.old_caret
            && self.state.text_drag.is_none()
            && (self.timer_reveal || !self.state.gesture.dragging() && !self.skip_reveal)
    }

    pub(super) fn reveal_offset(&self, x: f32, visual_row: usize, old: Vec2) -> Vec2 {
        let y = f32::from(CONTENT_TOP) + visual_row as f32 * self.typography.line_height();
        vec2(
            ensure_visible(x, old.x, self.viewport_rect.width(), 8.),
            ensure_visible(
                y,
                old.y,
                self.viewport_rect.height(),
                self.typography.line_height()
                    + caret_bottom_clearance(self.viewport_rect.height(), self.typography),
            ),
        )
    }

    pub(super) fn set_markdown(
        &mut self,
        view: Option<markdown::View>,
        geometry: Option<std::sync::Arc<std::sync::Mutex<markdown::Geometry>>>,
    ) {
        self.markdown = view;
        self.markdown_geometry = geometry;
    }
    pub(super) fn max_scroll_y(&self) -> f32 {
        let rows_height = self.markdown_geometry.as_ref().map_or_else(
            || {
                (if self.projecting {
                    self.active.document.line_count()
                } else {
                    super::folding::row_count(self.active)
                }) as f32
                    * self.typography.line_height()
            },
            |g| g.lock().unwrap().total(),
        );
        max_scroll_y(rows_height, self.viewport_rect.height(), self.typography)
    }
    pub(super) fn reveal_line_offset(
        &self,
        x: f32,
        index: usize,
        visual: &VisualLine,
        old: Vec2,
        cell_width: f32,
    ) -> Vec2 {
        if self.timer_reveal {
            let (top, height) = if let Some(geometry) = &self.markdown_geometry {
                let mut g = geometry.lock().unwrap();
                g.set(index, visual.height());
                let local = visual.local_rect(self.state.caret);
                let height = local.map_or(self.typography.line_height(), |r| r.height());
                (
                    g.text_top(index) + f32::from(CONTENT_TOP) + visual.caret_y(self.state.caret)
                        - height * 0.5,
                    height,
                )
            } else {
                (
                    f32::from(CONTENT_TOP) + index as f32 * self.typography.line_height(),
                    self.typography.line_height(),
                )
            };
            return vec2(
                timed_selection::relative(
                    x,
                    metrics::EDITOR_CARET_WIDTH,
                    old.x,
                    self.viewport_rect.width(),
                    3. * cell_width,
                ),
                timed_selection::relative(top, height, old.y, self.viewport_rect.height(), height)
                    .min(self.max_scroll_y()),
            );
        }
        if let Some(geometry) = &self.markdown_geometry {
            let mut g = geometry.lock().unwrap();
            g.set(index, visual.height());
            let local = visual.local_rect(self.state.caret);
            let y = g.text_top(index) + f32::from(CONTENT_TOP) + visual.caret_y(self.state.caret)
                - local.map_or(0., |r| r.height() * 0.5);
            vec2(
                ensure_visible(x, old.x, self.viewport_rect.width(), 8.),
                ensure_visible(
                    y,
                    old.y,
                    self.viewport_rect.height(),
                    local.map_or(self.typography.line_height(), |r| r.height())
                        + caret_bottom_clearance(self.viewport_rect.height(), self.typography),
                ),
            )
        } else {
            self.reveal_offset(x, index, old)
        }
    }
}

/// Default editable text cursor. Preserve explicit row controls, links,
/// resize or DnD cursors; only the real text viewport owns this default.
fn text_cursor(ui: &Ui, mut rect: Rect, maximum: Vec2, vertical_start: f32, enabled: bool) {
    if !enabled || ui.ctx().output(|o| o.cursor_icon != CursorIcon::Default) {
        return;
    }
    let strip = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
    if maximum.y > 0.
        && ui.input(|input| {
            input
                .pointer
                .hover_pos()
                .is_some_and(|pos| pos.y >= vertical_start)
        })
    {
        rect.max.x -= strip;
    }
    if maximum.x > 0. {
        rect.max.y -= strip;
    }
    if rect.is_positive() && ui.rect_contains_pointer(rect) {
        ui.ctx().set_cursor_icon(CursorIcon::Text);
    }
}

fn bounded_pointer(pos: Pos2, document: Rect, viewport: Rect) -> Pos2 {
    pos2(
        pos.x.clamp(
            document.left(),
            (document.right() - 1.).max(document.left()),
        ),
        pos.y.clamp(
            viewport.top() + f32::from(CONTENT_TOP),
            (viewport.bottom() - 1.).max(viewport.top() + f32::from(CONTENT_TOP)),
        ),
    )
}

/// Скролл меняется только при выходе каретки за viewport, а не
/// после каждой клавиши или при обычной ручной прокрутке.
fn ensure_visible(coordinate: f32, scroll: f32, viewport: f32, extent: f32) -> f32 {
    if coordinate < scroll {
        coordinate.max(0.)
    } else {
        scroll.max(coordinate + extent - viewport)
    }
}

fn keyboard_event(
    event: &mut Event,
    bindings: &crate::ui::keymap::Bindings,
) -> Option<EditorInput> {
    use msstudio::keymap::ActionId;
    let clipboard_action = match event {
        Event::Paste(_) => Some(ActionId::EditorPaste),
        Event::Copy => Some(ActionId::EditorCopy),
        Event::Cut => Some(ActionId::EditorCut),
        _ => None,
    };
    if let Some(action) = clipboard_action
        && !bindings.matches(action, event)
    {
        return None;
    }
    match event {
        Event::Text(text) if !text.is_empty() && !matches!(text.as_str(), "\n" | "\r") => {
            Some(EditorInput::Type(std::mem::take(text)))
        }
        Event::Paste(text) if !text.is_empty() => Some(EditorInput::Insert(std::mem::take(text))),
        Event::Copy => Some(EditorInput::Copy),
        Event::Cut => Some(EditorInput::Cut),
        Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } => key_command(bindings, *key, *physical_key, *modifiers),
        _ => None,
    }
}

/// Эти команды обслуживают состояние, буфер обмена или прокрутку,
/// но не перемещают каретку и не редактируют документ.
fn wakes_caret(command: &EditorInput) -> bool {
    !matches!(
        command,
        EditorInput::EndTyping
            | EditorInput::PublishSelection
            | EditorInput::Copy
            | EditorInput::ScrollRows(_)
    )
}

fn publishes_keyboard_selection(command: &EditorInput) -> bool {
    matches!(
        command,
        EditorInput::SelectAll
            | EditorInput::Move { extend: true, .. }
            | EditorInput::MoveVertical { extend: true, .. }
            | EditorInput::Operation(_)
            | EditorInput::ExpandSelection { .. }
            | EditorInput::Undo
            | EditorInput::Redo
    )
}

#[cfg(test)]
mod tests;
