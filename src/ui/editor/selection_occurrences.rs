use std::{
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver, TryRecvError},
    },
};

use eframe::egui::{Context, CursorIcon, Event, Id, PointerButton, Pos2, Rect, Shape, Ui, pos2};

use msstudio::editor_engine::{Revision, Selection};

use crate::{
    presentation::{Action, EditorBatch, EditorDocument, EditorInput},
    workspace::TextSource,
};

use super::{color, find, surface::Surface};

const INLINE_FILE_BYTES: usize = 16 * 1024;
const INLINE_QUERY_BYTES: usize = 128;
const MARK_WIDTH: f32 = 14.;
const MARK_HEIGHT: f32 = 2.;
const MARK_HIT_DISTANCE: f32 = 4.;

#[derive(Clone, Copy, PartialEq, Eq)]
struct SelectionKey {
    owner: Id,
    revision: Revision,
    range: Selection,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    selection: SelectionKey,
    options: find::Options,
}

struct Pending {
    key: Key,
    cancel: Arc<AtomicBool>,
    result: Receiver<Option<Vec<Range<usize>>>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

#[derive(Default)]
struct State {
    pending: Option<Pending>,
    finished: Option<(Key, Arc<[Range<usize>]>)>,
    suppressed: Option<SelectionKey>,
    pressed: Option<(Key, usize)>,
    center: Option<(Id, Revision, usize)>,
}

type Shared = Arc<Mutex<State>>;

fn state(ctx: &Context, create: bool) -> Option<Shared> {
    let id = Id::unique("editor-selection-occurrences");
    ctx.data_mut(|data| {
        if create {
            Some(data.get_temp_mut_or_default::<Shared>(id).clone())
        } else {
            data.get_temp(id)
        }
    })
}

/// Не держим результаты закрытых вкладок. Отменённый поток должен
/// сначала отпустить снимок, только потом запускаем новый.
pub(super) fn retain(ctx: &Context, owner: Option<Id>) {
    if let Some(state) = state(ctx, false) {
        let mut state = state.lock().unwrap();
        if let Some(pending) = &state.pending
            && Some(pending.key.selection.owner) != owner
        {
            pending.cancel.store(true, Relaxed);
        }
        if state
            .finished
            .as_ref()
            .is_some_and(|(key, _)| Some(key.selection.owner) != owner)
        {
            state.finished = None;
        }
        if state
            .pressed
            .is_some_and(|(key, _)| Some(key.selection.owner) != owner)
        {
            state.pressed = None;
        }
        if state.suppressed.is_some_and(|key| Some(key.owner) != owner) {
            state.suppressed = None;
        }
        if state.center.is_some_and(|(id, ..)| Some(id) != owner) {
            state.center = None;
        }
    }
}

pub(super) struct Matches {
    key: Key,
    pub(super) ranges: Arc<[Range<usize>]>,
}

pub(super) fn prepare(
    ctx: &Context,
    active: &EditorDocument,
    owner: Id,
    enabled: bool,
    search: &find::EditorFind,
) -> Option<Matches> {
    let buffer = active.editor_buffer.as_ref()?;
    let range = buffer.primary.range();
    let selection = |range: Range<usize>| SelectionKey {
        owner,
        revision: buffer.revision,
        range: Selection {
            anchor: range.start,
            head: range.end,
        },
    };
    let closing = search
        .select_jump
        .then(|| search.jump.clone())
        .flatten()
        .map(selection);
    let eligible = enabled
        && !search.open
        && closing.is_none()
        && buffer.caret_count == 1
        && !range.is_empty()
        && active.document.line_index(range.start) == active.document.line_index(range.end);
    let state = state(ctx, eligible || closing.is_some())?;
    let mut state = state.lock().unwrap();
    let selected = selection(range);
    if let Some(closing) = closing {
        state.suppressed = Some(closing);
    } else if state.suppressed.is_some_and(|old| old != selected) {
        state.suppressed = None;
    }
    let key = (eligible && state.suppressed != Some(selected)).then(|| Key {
        selection: selected,
        options: find::occurrence_options(ctx, active.epoch),
    });
    let text = &active.document.text;
    if let Some(pending) = &state.pending {
        let old_key = pending.key;
        let cancelled = pending.cancel.load(Relaxed);
        if key != Some(old_key) {
            pending.cancel.store(true, Relaxed);
        }
        match pending.result.try_recv() {
            Ok(result) => {
                if key == Some(old_key) && !cancelled {
                    state.finished = Some((old_key, result.unwrap_or_default().into()));
                }
                state.pending = None;
            }
            Err(TryRecvError::Disconnected) => state.pending = None,
            Err(TryRecvError::Empty) => (),
        }
    }

    if state
        .finished
        .as_ref()
        .is_some_and(|(old, _)| key != Some(*old))
    {
        state.finished = None;
    }
    if state.pressed.is_some_and(|(old, _)| key != Some(old)) {
        state.pressed = None;
    }
    let key = key?;
    if let Some((_, ranges)) = &state.finished {
        return (!ranges.is_empty()).then(|| Matches {
            key,
            ranges: ranges.clone(),
        });
    }
    if state.pending.is_some() {
        return None;
    }
    let range = selected.range.range();
    if text.len() <= INLINE_FILE_BYTES && range.len() <= INLINE_QUERY_BYTES {
        let ranges: Arc<[_]> =
            find::Matches::selection_occurrences(text, range, key.options, || false)
                .unwrap_or_default()
                .into();
        state.finished = Some((key, ranges.clone()));
        return (!ranges.is_empty()).then_some(Matches { key, ranges });
    }
    state.pending = start(ctx, text.clone(), key);
    None
}

fn start(ctx: &Context, text: TextSource, key: Key) -> Option<Pending> {
    let (send, result) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("editor-selection-occurrences".to_owned())
        .spawn(move || {
            let ranges = find::Matches::selection_occurrences(
                &text,
                key.selection.range.range(),
                key.options,
                || worker_cancel.load(Relaxed),
            );
            drop(text);
            if send.send(ranges).is_ok() {
                ctx.request_repaint();
            }
        })
        .ok()?;
    Some(Pending {
        key,
        cancel,
        result,
    })
}

pub(super) fn take_center(ctx: &Context, owner: Id, revision: Revision, byte: usize) -> bool {
    state(ctx, false)
        .is_some_and(|state| state.lock().unwrap().center.take() == Some((owner, revision, byte)))
}

/// Метки по той же вертикальной шкале, что и полоска, без отдельной
/// панели и без копии текста. На коротком документе масштаб не растягиваем.
pub(super) struct Stripe {
    pub(super) track: Rect,
    pub(super) inner: Rect,
    pub(super) offset_y: f32,
    pub(super) content_height: f32,
    pub(super) obscured: Option<Rect>,
}

struct Mark {
    rect: Rect,
    start: usize,
    visible: bool,
}

impl Stripe {
    fn mark(&self, y: f32, start: usize) -> Mark {
        let height = self.track.height().min(MARK_HEIGHT);
        let y = y * (self.track.height() / self.content_height.max(1.)).min(1.);
        let y = y.round().clamp(0., self.track.height() - height);
        // Полоса совпадений заканчивается у края трека редактора,
        // независимо от собственного отступа плавающего бегунка.
        let right = self.inner.right();
        let rect = Rect::from_min_max(
            pos2(
                (right - MARK_WIDTH).max(self.inner.left()),
                self.track.top() + y,
            ),
            pos2(right, self.track.top() + y + height),
        );
        Mark {
            rect,
            start,
            visible: false,
        }
    }
}

pub(super) fn stripe(
    ui: &Ui,
    (painter, layer): (&eframe::egui::Painter, eframe::egui::layers::ShapeIdx),
    stripe: Stripe,
    matches: &Matches,
    palette_color: u32,
    row_y: impl Fn(usize) -> f32,
    surface: &mut Surface<'_>,
) -> Option<Range<usize>> {
    let viewport_clip = ui.clip_rect();
    if stripe.inner.width() <= 0. || stripe.track.height() <= 0. {
        return None;
    }
    let mut marks = Vec::with_capacity(matches.ranges.len());
    let mut shapes = Vec::with_capacity(matches.ranges.len());
    for range in matches.ranges.iter() {
        let row = row_y(range.start);
        let mut mark = stripe.mark(row, range.start);
        mark.visible = row >= stripe.offset_y && row < stripe.offset_y + stripe.inner.height();
        if shapes.last().is_none_or(|(last, _)| *last != mark.rect) {
            shapes.push((
                mark.rect,
                Shape::rect_filled(mark.rect, 0., color(palette_color)),
            ));
        }
        marks.push(mark);
    }
    painter.set(
        layer,
        Shape::Vec(shapes.into_iter().map(|(_, shape)| shape).collect()),
    );
    let at = |pos: Pos2| -> Option<&Mark> {
        if !viewport_clip.contains(pos)
            || !stripe.track.contains(pos)
            || stripe.obscured.is_some_and(|bounds| bounds.contains(pos))
        {
            return None;
        }
        marks
            .iter()
            .filter(|mark| mark.rect.x_range().contains(pos.x))
            .map(|mark| (mark, (mark.rect.center().y - pos.y).abs()))
            .filter(|(_, delta)| *delta <= MARK_HIT_DISTANCE)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(mark, _)| mark)
    };
    let state = state(ui.ctx(), false)?;
    let mut state = state.lock().unwrap();
    if eframe::egui::Popup::is_any_open(ui.ctx()) {
        state.pressed = None;
        return None;
    }
    if ui
        .input(|input| input.pointer.hover_pos())
        .and_then(at)
        .is_some_and(|mark| mark.visible)
    {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    ui.input(|input| {
        let mut target = None;
        for event in &input.raw.events {
            match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers,
                } => {
                    let mark = modifiers.is_none().then(|| at(*pos)).flatten();
                    if *pressed {
                        state.pressed = mark.map(|mark| (matches.key, mark.start));
                        if let Some(mark) = mark {
                            // Область метки имеет приоритет над символами под ней,
                            // но не меняет штатное перетаскивание бегунка ScrollArea.
                            surface.exclude_control_presses(
                                mark.rect.expand2(eframe::egui::vec2(0., MARK_HIT_DISTANCE)),
                            );
                        }
                    } else if let Some((key, start)) = state.pressed.take()
                        && key == matches.key
                        && mark.is_some_and(|mark| mark.start == start)
                        && input.pointer.button_clicked(PointerButton::Primary)
                    {
                        target = matches
                            .ranges
                            .iter()
                            .find(|range| range.start == start)
                            .cloned();
                    }
                }
                Event::PointerGone | Event::WindowFocused(false) => state.pressed = None,
                _ => {}
            }
        }
        target
    })
}

pub(super) fn jump(
    ui: &Ui,
    document: &EditorDocument,
    owner: Id,
    target: Range<usize>,
    actions: &mut Vec<Action>,
) -> Option<EditorBatch> {
    let revision = document.editor_buffer.as_ref()?.revision;
    state(ui.ctx(), false)?.lock().unwrap().center = Some((owner, revision, target.start));
    ui.memory_mut(|memory| memory.request_focus(owner));
    actions.push(Action::FocusEditor);
    Some(EditorBatch {
        id: document.id,
        epoch: document.epoch,
        generation: document.generation,
        revision,
        commands: vec![EditorInput::FindJump {
            range: target,
            select: false,
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::editor::test_fixture;

    #[test]
    fn selection_occurrences_drop_completed_stale_work_before_new_selection() {
        let context = Context::default();
        let (mut workspace, mut document) =
            test_fixture::editor("alpha alpha beta beta", "readme.txt", true);
        let owner = Id::unique("selection-occurrence-stale-fixture");
        let revision = document.editor_buffer.as_ref().unwrap().revision;
        let old = Key {
            selection: SelectionKey {
                owner,
                revision,
                range: Selection { anchor: 0, head: 5 },
            },
            options: find::Options::default(),
        };
        let (send, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        state(&context, true).unwrap().lock().unwrap().pending = Some(Pending {
            key: old,
            cancel: cancel.clone(),
            result,
        });
        test_fixture::select(
            &mut workspace,
            &mut document,
            Selection {
                anchor: 12,
                head: 16,
            },
        );
        let find = find::EditorFind::default();
        assert!(prepare(&context, &document, owner, true, &find).is_none());
        assert!(cancel.load(Relaxed));
        send.send(Some(std::iter::once(6..11).collect())).unwrap();
        let fresh = prepare(&context, &document, owner, true, &find).unwrap();
        assert_eq!(fresh.ranges.as_ref(), std::slice::from_ref(&(17..21)));
        document.editor_buffer.as_mut().unwrap().caret_count = 2;
        assert!(prepare(&context, &document, owner, true, &find).is_none());
    }
}
