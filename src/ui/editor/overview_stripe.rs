//! Общий слой отметок в треке прокрутки редактора. Использует только
//! готовые сведения текущего снимка и ту же шкалу визуальных строк.

use eframe::egui::{
    Context, CursorIcon, Event, Id, Painter, PointerButton, Pos2, Rect, Sense, Shape, Tooltip, Ui,
    layers::ShapeIdx, pos2, vec2,
};
use msstudio::editor_engine::Revision;

use crate::{
    presentation::{Action, EditorBatch, EditorDocument, EditorInput},
    theme::EditorPalette,
    workspace::{PreviewText, SyntaxDiagnosticKind, SyntaxFormat},
};

use super::{Studio, color, selection_occurrences, surface::Surface};

pub(super) const MARK_WIDTH: f32 = 14.;
const MARK_HEIGHT: f32 = 2.;
const MARK_HIT_DISTANCE: f32 = 4.;
const MAX_TOOLTIP_ROWS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Occurrence {
        key: selection_occurrences::Key,
        start: usize,
        end: usize,
    },
    Todo {
        start: usize,
        end: usize,
    },
    Diagnostic {
        start: usize,
        end: usize,
        kind: SyntaxDiagnosticKind,
        index: usize,
    },
}

impl Target {
    fn start(self) -> usize {
        match self {
            Self::Occurrence { start, .. }
            | Self::Todo { start, .. }
            | Self::Diagnostic { start, .. } => start,
        }
    }

    fn is_diagnostic(self) -> bool {
        matches!(self, Self::Diagnostic { .. })
    }

    // При одинаковом положении диагностика рисуется и выбирается
    // поверх задач, задачи — поверх обычных совпадений.
    fn priority(self) -> u8 {
        match self {
            Self::Occurrence { .. } => 0,
            Self::Todo { .. } => 1,
            Self::Diagnostic { .. } => 2,
        }
    }

    fn color(self, palette: &EditorPalette) -> u32 {
        match self {
            Self::Occurrence { .. } => palette.selection_occurrence_stripe,
            Self::Todo { .. } => palette.todo_stripe,
            Self::Diagnostic { kind, .. } if !kind.is_error() => palette.inspection_warning,
            Self::Diagnostic { .. } => palette.inspection_error,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner {
    widget: Id,
    revision: Option<Revision>,
}

impl Owner {
    fn new(widget: Id, active: &EditorDocument) -> Self {
        Self {
            widget,
            revision: active.editor_buffer.as_ref().map(|buffer| buffer.revision),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Press {
    owner: Owner,
    target: Target,
}

#[derive(Clone, Copy, Default)]
struct State {
    pressed: Option<Press>,
    center: Option<(Owner, (usize, usize))>,
}

fn state_id() -> Id {
    Id::unique("editor-overview-stripe")
}

pub(super) fn retain(ctx: &Context, owner: Option<Id>) {
    ctx.data_mut(|data| {
        if let Some(mut state) = data.get_temp::<State>(state_id()) {
            if state
                .pressed
                .is_some_and(|press| Some(press.owner.widget) != owner)
            {
                state.pressed = None;
            }
            if state
                .center
                .is_some_and(|(stamp, _)| Some(stamp.widget) != owner)
            {
                state.center = None;
            }
            data.insert_temp(state_id(), state);
        }
    });
}

pub(super) fn cancel_press(ctx: &Context) {
    ctx.data_mut(|data| {
        if let Some(mut state) = data.get_temp::<State>(state_id()) {
            state.pressed = None;
            data.insert_temp(state_id(), state);
        }
    });
}

pub(super) fn take_center(ctx: &Context, owner: Id, active: &EditorDocument) -> bool {
    ctx.data_mut(|data| {
        let Some(mut state) = data.get_temp::<State>(state_id()) else {
            return false;
        };
        let center = state.center.take();
        data.insert_temp(state_id(), state);
        center == Some((Owner::new(owner, active), active.caret))
    })
}

/// Масштаб короткого документа не растягивается. Координата конца
/// многострочной диагностики использует тот же индекс видимых строк.
pub(super) struct Stripe {
    pub(super) track: Rect,
    pub(super) inner: Rect,
    pub(super) offset_y: f32,
    pub(super) content_height: f32,
}

struct Mark {
    rect: Rect,
    target: Target,
    visible: bool,
}

impl Stripe {
    fn mark(&self, start_y: f32, end_y: f32, target: Target) -> Mark {
        let height = self.track.height().min(MARK_HEIGHT);
        let scale = (self.track.height() / self.content_height.max(1.)).min(1.);
        let top = (start_y * scale)
            .round()
            .clamp(0., self.track.height() - height);
        let bottom = (end_y * scale)
            .round()
            .max(top + height)
            .min(self.track.height());
        let right = self.inner.right();
        let rect = Rect::from_min_max(
            pos2(
                (right - MARK_WIDTH).max(self.inner.left()),
                self.track.top() + top,
            ),
            pos2(right, self.track.top() + bottom),
        );
        Mark {
            rect,
            target,
            visible: start_y >= self.offset_y && start_y < self.offset_y + self.inner.height(),
        }
    }
}

pub(super) fn has_todos(document: &PreviewText) -> bool {
    // Любой комментарий в строгом JSON — нарушение синтаксиса.
    // Не выдаём зелёную метку в тех местах, где валидатор возвращает
    // только первое нарушение, но оставляем начертание самой пометки.
    document.syntax_format() != Some(SyntaxFormat::Json) && !document.todo_highlights().is_empty()
}

pub(super) struct Layout {
    owner: Owner,
    stripe: Stripe,
    marks: Vec<Mark>,
}

impl Layout {
    pub(super) fn paint(
        (painter, layer): (&Painter, ShapeIdx),
        stripe: Stripe,
        active: &EditorDocument,
        owner: Id,
        matches: Option<&selection_occurrences::Matches>,
        palette: &EditorPalette,
        row_y: impl Fn(usize) -> f32,
    ) -> Option<Self> {
        if stripe.inner.width() <= 0. || stripe.track.height() <= 0. {
            return None;
        }
        let mut marks = Vec::new();
        if let Some(matches) = matches {
            for range in matches.ranges.iter() {
                let row = row_y(range.start);
                marks.push(stripe.mark(
                    row,
                    row,
                    Target::Occurrence {
                        key: matches.key,
                        start: range.start,
                        end: range.end,
                    },
                ));
            }
        }
        if has_todos(&active.document) {
            for todo in active
                .document
                .todo_highlights()
                .iter()
                .filter(|todo| todo.starts_task())
            {
                let range = todo.range();
                let row = row_y(range.start);
                marks.push(stripe.mark(
                    row,
                    row,
                    Target::Todo {
                        start: range.start,
                        end: range.end,
                    },
                ));
            }
        }
        // Неполная проверка/лимит — не ошибка в строке. Проекция старой
        // диагностики не является адресом новой ошибки после редактирования.
        if let Some(analysis) = active.document.highlight_analysis() {
            for (index, diagnostic) in
                analysis.display_diagnostics().enumerate().filter(|(_, d)| {
                    d.kind.is_error()
                        || (d.kind == SyntaxDiagnosticKind::ExtensionWarning
                            && active.document.diagnostics_current())
                })
            {
                let start = diagnostic.range.start;
                let end = diagnostic.range.end;
                marks.push(stripe.mark(
                    row_y(start),
                    row_y(end),
                    Target::Diagnostic {
                        start,
                        end,
                        kind: diagnostic.kind,
                        index,
                    },
                ));
            }
        }
        if marks.is_empty() {
            return None;
        }
        // Объединяем только отрезки одного типа, не теряя исходные
        // адреса при выборе или показе подсказки.
        marks.sort_unstable_by(|a, b| {
            a.target
                .priority()
                .cmp(&b.target.priority())
                .then_with(|| a.rect.top().total_cmp(&b.rect.top()))
                .then_with(|| a.target.start().cmp(&b.target.start()))
        });
        let mut rectangles: Vec<(Rect, Target)> = Vec::with_capacity(marks.len());
        for mark in &marks {
            if let Some((rect, previous)) = rectangles.last_mut()
                && previous.priority() == mark.target.priority()
                && rect.bottom() >= mark.rect.top()
            {
                *rect = rect.union(mark.rect);
            } else {
                rectangles.push((mark.rect, mark.target));
            }
        }
        painter.set(
            layer,
            Shape::Vec(
                rectangles
                    .into_iter()
                    .map(|(rect, target)| {
                        Shape::rect_filled(rect, 0., color(target.color(palette)))
                    })
                    .collect(),
            ),
        );
        Some(Self {
            owner: Owner::new(owner, active),
            stripe,
            marks,
        })
    }

    fn nearby(&self, pos: Pos2) -> impl Iterator<Item = &Mark> {
        self.marks.iter().filter(move |mark| {
            mark.rect.x_range().contains(pos.x)
                && pos.y >= mark.rect.top() - MARK_HIT_DISTANCE
                && pos.y <= mark.rect.bottom() + MARK_HIT_DISTANCE
        })
    }

    fn at(&self, pos: Pos2, diagnostics_current: bool) -> Option<&Mark> {
        let distance = |mark: &Mark| {
            (mark.rect.top() - pos.y)
                .max(pos.y - mark.rect.bottom())
                .max(0.)
        };
        self.nearby(pos)
            .filter(|m| diagnostics_current || !m.target.is_diagnostic())
            .min_by(|a, b| {
                distance(a)
                    .total_cmp(&distance(b))
                    // Совпавший видимый отрезок должен вести именно к ошибке.
                    .then_with(|| b.target.priority().cmp(&a.target.priority()))
                    .then_with(|| {
                        (a.rect.top() - pos.y)
                            .abs()
                            .total_cmp(&(b.rect.top() - pos.y).abs())
                    })
                    .then_with(|| a.target.start().cmp(&b.target.start()))
            })
    }

    pub(super) fn interact(
        &self,
        studio: &Studio,
        ui: &Ui,
        active: &EditorDocument,
        obscured: impl Fn(Pos2) -> bool,
        mut surface: Option<&mut Surface<'_>>,
    ) -> Option<Target> {
        if !ui.is_enabled() || eframe::egui::Popup::is_any_open(ui.ctx()) {
            cancel_press(ui.ctx());
            return None;
        }
        let clip = ui.clip_rect().intersect(self.stripe.track);
        let diagnostics_current = active.document.diagnostics_current();
        let at = |pos: Pos2| {
            (clip.contains(pos) && !obscured(pos))
                .then(|| self.at(pos, diagnostics_current))
                .flatten()
        };
        let hover = ui
            .input(|input| input.pointer.hover_pos())
            .and_then(|pos| at(pos).map(|mark| (pos, mark)));
        if let Some((pos, mark)) = hover {
            if mark.visible || mark.target.priority() != 0 {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if mark.target.is_diagnostic()
                && let Some(format) = active.document.syntax_format()
            {
                let response = ui.interact(
                    mark.rect
                        .expand2(vec2(0., MARK_HIT_DISTANCE))
                        .intersect(clip),
                    self.owner
                        .widget
                        .with(("diagnostic-stripe", mark.target.start())),
                    Sense::hover(),
                );
                Tooltip::for_enabled(&response).at_pointer().show(|ui| {
                    ui.set_max_width(360.);
                    let mut count = 0;
                    for nearby in self.nearby(pos).filter(|m| m.target.is_diagnostic()) {
                        count += 1;
                        if count <= MAX_TOOLTIP_ROWS
                            && let Target::Diagnostic {
                                start,
                                kind,
                                index,
                                end,
                            } = nearby.target
                            && let Some(diagnostic) = active
                                .document
                                .analysis()
                                .and_then(|analysis| analysis.diagnostics().nth(index))
                            && diagnostic.range.start == start
                            && diagnostic.range.end == end
                            && diagnostic.kind == kind
                        {
                            let (line, column) = active.document.line_column(start);
                            ui.label(studio.syntax_error_location(
                                format,
                                kind,
                                diagnostic.reason,
                                line,
                                column,
                            ));
                        }
                    }
                    if count > MAX_TOOLTIP_ROWS {
                        ui.label(
                            studio
                                .localization
                                .text(crate::localization::Key::ProblemsCount)
                                .replace("{count}", &count.to_string()),
                        );
                    }
                });
            } else if let Target::Todo { start, .. } = mark.target {
                let response = ui.interact(
                    mark.rect
                        .expand2(vec2(0., MARK_HIT_DISTANCE))
                        .intersect(clip),
                    self.owner.widget.with(("todo-stripe", start)),
                    Sense::hover(),
                );
                Tooltip::for_enabled(&response).at_pointer().show(|ui| {
                    ui.set_max_width(360.);
                    ui.label(todo_tooltip(active.document.todo_lines(start)));
                });
            }
        }
        let mut state = ui
            .ctx()
            .data_mut(|data| data.get_temp::<State>(state_id()))
            .unwrap_or_default();
        if state.pressed.is_some_and(|press| {
            press.owner != self.owner || !self.marks.iter().any(|m| m.target == press.target)
        }) {
            state.pressed = None;
        }
        let target = ui.input(|input| {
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
                            state.pressed = mark.map(|mark| Press {
                                owner: self.owner,
                                target: mark.target,
                            });
                            if let Some(mark) = mark
                                && let Some(surface) = surface.as_deref_mut()
                            {
                                // Текст под меткой не получает PRIMARY, но штатный
                                // drag бегунка ScrollArea остаётся независимым.
                                surface.exclude_control_presses(
                                    mark.rect.expand2(vec2(0., MARK_HIT_DISTANCE)),
                                );
                            }
                        } else if let Some(press) = state.pressed.take()
                            && mark.is_some_and(|mark| mark.target == press.target)
                            && input.pointer.button_clicked(PointerButton::Primary)
                        {
                            target = Some(press.target);
                        }
                    }
                    Event::PointerGone | Event::WindowFocused(false) => state.pressed = None,
                    _ => {}
                }
            }
            target
        });
        ui.ctx()
            .data_mut(|data| data.insert_temp(state_id(), state));
        target
    }
}

/// Подсказка включает подтверждённые продолжения задачи. Как в IDEA,
/// длинное описание сокращается посередине, сохраняя большую часть конца.
fn todo_tooltip<'a>(lines: impl DoubleEndedIterator<Item = &'a str> + Clone) -> String {
    const LIMIT: usize = 1024;
    const RIGHT: usize = LIMIT * 7 / 10;
    const LEFT: usize = LIMIT - RIGHT - 3;
    let joined = lines
        .clone()
        .enumerate()
        .flat_map(|(i, part)| (i > 0).then_some('\n').into_iter().chain(part.chars()));
    let mut total = 0;
    let prefix = joined.take_while(|c| {
        total += c.len_utf16();
        total <= LIMIT
    });
    let text: String = prefix.collect();
    if total <= LIMIT {
        return text;
    }
    let mut used = 0;
    let mut shortened: String = text
        .chars()
        .take_while(|c| {
            used += c.len_utf16();
            used <= LEFT
        })
        .collect();
    shortened.push_str("...");
    let mut used = 0;
    let mut reversed = lines.rev().peekable();
    let suffix: Vec<_> = std::iter::from_fn(|| {
        let part = reversed.next()?;
        Some(part.chars().rev().chain(reversed.peek().map(|_| '\n')))
    })
    .flatten()
    .take_while(|c| {
        used += c.len_utf16();
        used <= RIGHT
    })
    .collect();
    shortened.extend(suffix.into_iter().rev());
    shortened
}

/// Навигация использует прежние команды редактора, а только одноразовая
/// отметка центра принадлежит UI. Проверка актуальности ошибки повторяется
/// при dispatch NavigateDiagnosticAt.
pub(super) fn jump(
    ui: &Ui,
    active: &EditorDocument,
    owner: Id,
    target: Target,
    actions: &mut Vec<Action>,
) -> Option<EditorBatch> {
    if target.is_diagnostic() && !active.document.diagnostics_current() {
        return None;
    }
    let stamp = Owner::new(owner, active);
    let byte = target.start();
    let caret = active.document.line_column(byte);
    ui.ctx().data_mut(|data| {
        data.get_temp_mut_or_default::<State>(state_id()).center = Some((stamp, caret))
    });
    if stamp.revision.is_some() {
        ui.memory_mut(|memory| memory.request_focus(owner));
    }
    match target {
        Target::Occurrence { start, end, .. } | Target::Todo { start, end } => {
            if matches!(target, Target::Todo { .. }) && stamp.revision.is_none() {
                actions.push(Action::SetCaret(active.id, caret.0, caret.1));
                return None;
            }
            actions.push(Action::FocusEditor);
            Some(EditorBatch {
                id: active.id,
                epoch: active.epoch,
                generation: active.generation,
                revision: stamp.revision?,
                commands: vec![EditorInput::FindJump {
                    range: start..end,
                    select: false,
                }],
            })
        }
        Target::Diagnostic { start, .. } => {
            actions.push(Action::NavigateDiagnosticAt(
                active.id,
                active.generation,
                stamp.revision,
                start,
            ));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(start: usize, end: usize) -> Target {
        Target::Diagnostic {
            start,
            end,
            kind: SyntaxDiagnosticKind::Syntax,
            index: 0,
        }
    }

    fn stripe(content_height: f32) -> Stripe {
        let inner = Rect::from_min_max(pos2(0., 0.), pos2(100., 200.));
        Stripe {
            track: inner.with_min_y(20.),
            inner,
            offset_y: 0.,
            content_height,
        }
    }

    #[test]
    fn error_stripe_geometry_short_compressed_multiline_and_bottom() {
        let short = stripe(100.);
        assert_eq!(
            short.mark(22., 22., target(0, 0)).rect,
            Rect::from_min_max(pos2(86., 42.), pos2(100., 44.))
        );
        assert_eq!(short.mark(22., 66., target(0, 5)).rect.height(), 44.);
        let long = stripe(1800.);
        assert_eq!(
            long.mark(600., 800., target(2, 8)).rect,
            Rect::from_min_max(pos2(86., 80.), pos2(100., 100.))
        );
        assert_eq!(
            long.mark(1800., 1800., target(8, 8)).rect,
            Rect::from_min_max(pos2(86., 198.), pos2(100., 200.))
        );
    }

    #[test]
    fn todo_stripe_uses_shared_geometry_and_never_steals_a_diagnostic() {
        let stripe = stripe(100.);
        let todo = Target::Todo { start: 5, end: 15 };
        let todo_mark = stripe.mark(22., 22., todo);
        assert_eq!(
            todo_mark.rect,
            Rect::from_min_max(pos2(86., 42.), pos2(100., 44.))
        );
        let layout = Layout {
            marks: vec![
                todo_mark,
                stripe.mark(22., 22., target(2, 17)),
                stripe.mark(44., 44., todo),
            ],
            owner: Owner {
                widget: Id::NULL,
                revision: None,
            },
            stripe,
        };
        assert!(
            layout
                .at(pos2(92., 43.), true)
                .unwrap()
                .target
                .is_diagnostic()
        );
        assert_eq!(layout.at(pos2(92., 43.), false).unwrap().target.start(), 5);
        assert_eq!(layout.at(pos2(92., 65.), true).unwrap().target.start(), 5);
    }

    #[test]
    fn illegal_json_comments_do_not_create_green_todo_markers() {
        let source = "{/* TODO first */\n/* FIXME second */}";
        let json = PreviewText::for_path(source.into(), std::path::Path::new("x.json"));
        assert!(json.first_error().is_some());
        assert_eq!(json.todo_highlights().len(), 2);
        assert!(!has_todos(&json));
        let yaml = PreviewText::for_path("# TODO first".into(), std::path::Path::new("x.yml"));
        assert!(has_todos(&yaml));
    }

    #[test]
    fn todo_tooltip_keeps_continuations_and_unicode_on_truncation() {
        assert_eq!(
            todo_tooltip(["TODO Привет", "отступ"].into_iter()),
            "TODO Привет\nотступ"
        );
        let long = format!("TODO: {} Конец", "😀".repeat(1024));
        let result = todo_tooltip([long.as_str()].into_iter());
        assert!(result.starts_with("TODO: "));
        assert!(result.contains("..."));
        assert!(result.ends_with(" Конец"));
        assert!(result.encode_utf16().count() <= 1024);
    }

    #[test]
    fn nearby_diagnostics_choose_closest_span_and_stable_first_byte_on_overlap() {
        let stripe = stripe(150.);
        let marks = vec![
            stripe.mark(22., 22., target(12, 14)),
            stripe.mark(22., 22., target(8, 10)),
            stripe.mark(30., 80., target(20, 40)),
        ];
        let layout = Layout {
            owner: Owner {
                widget: Id::NULL,
                revision: None,
            },
            stripe,
            marks,
        };
        assert_eq!(layout.at(pos2(92., 43.), true).unwrap().target.start(), 8);
        assert_eq!(layout.nearby(pos2(92., 43.)).count(), 2);
        assert_eq!(layout.at(pos2(92., 90.), true).unwrap().target.start(), 20);
        assert!(layout.at(pos2(70., 43.), true).is_none());
        assert!(layout.at(pos2(92., 140.), true).is_none());
    }
}
