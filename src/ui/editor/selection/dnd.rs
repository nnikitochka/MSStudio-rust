//! Перетаскивание выделенного текста только внутри одного документа.
mod operation;

use eframe::egui::{
    Color32, CursorIcon, Event, Galley, Id, Key, Modifiers, OutputCommand, PointerButton, Pos2,
    Stroke, Ui, pos2,
    text::{CCursor, CCursorRange},
    text_edit::TextEditOutput,
    vec2,
};

use crate::{
    presentation::{EditorDocument, EditorModel},
    ui::editor::{editable::widget_id, links},
    workspace::TextSource,
};
pub(in crate::ui::editor) use operation::DropPlan;

#[derive(Clone)]
struct Drag {
    source: TextSource,
    range: CCursorRange,
    press: Pos2,
    frame: u64,
    dragging: bool,
    cancelled: bool,
}

#[derive(Clone)]
struct Pending {
    source: TextSource,
    range: CCursorRange,
    frame: u64,
    plan: DropPlan,
}

#[derive(Clone)]
enum State {
    Held(Drag),
    Drop(Pending),
}

#[derive(Clone, Copy, Default)]
pub(in crate::ui::editor) struct Observation {
    pub owned: bool,
    target: Option<CCursor>,
    dragging: bool,
    copy: bool,
}

fn state_id(widget: Id) -> Id {
    widget.with("document-drag-selection")
}

pub(in crate::ui::editor) fn release(map: &mut eframe::egui::util::IdTypeMap, widget: Id) {
    map.remove::<State>(state_id(widget));
}

pub(in crate::ui) fn takes_escape(context: &eframe::egui::Context, editor: &EditorModel) -> bool {
    let Some(document) = &editor.document else {
        return false;
    };
    let id = widget_id(document.epoch, document.id, document.generation);
    editor.active && context.data_mut(|data| matches!(data.get_temp::<State>(state_id(id)), Some(State::Held(drag)) if drag.source.same_identity(&document.document.text)))
}

fn load(ui: &Ui, widget: Id) -> Option<State> {
    ui.ctx().data_mut(|data| data.get_temp(state_id(widget)))
}

fn save(ui: &Ui, widget: Id, state: State) {
    ui.ctx()
        .data_mut(|data| data.insert_temp(state_id(widget), state));
}

fn clear(ui: &Ui, widget: Id) {
    ui.ctx().data_mut(|data| release(data, widget));
}

pub(in crate::ui::editor) fn conflicting_input(event: &Event) -> bool {
    match event {
        Event::Key {
            key, pressed: true, ..
        } => !matches!(
            key,
            Key::ControlLeft
                | Key::ControlRight
                | Key::ShiftLeft
                | Key::ShiftRight
                | Key::AltLeft
                | Key::AltRight
                | Key::SuperLeft
                | Key::SuperRight
        ),
        Event::Text(_)
        | Event::Copy
        | Event::Cut
        | Event::Paste(_)
        | Event::MiddleClickPaste { .. }
        | Event::AccessKitActionRequest(_) => true,
        Event::Ime(
            eframe::egui::ImeEvent::Preedit { text, .. } | eframe::egui::ImeEvent::Commit(text),
        ) => !text.is_empty(),
        _ => false,
    }
}

/// Не отдаем TextEdit клавиатурное редактирование во время незавершённого DnD.
/// Escape отменяет жест, а не превращается в изменение старого диапазона.
pub(in crate::ui::editor) fn prepare(
    ui: &Ui,
    widget: Id,
    document: &EditorDocument,
    allowed: bool,
) {
    let Some(mut state) = load(ui, widget) else {
        return;
    };
    let focused = ui.input(|input| input.focused);
    let frame = ui.ctx().cumulative_frame_nr();
    let (source, previous_frame) = match &state {
        State::Held(drag) => (&drag.source, drag.frame),
        State::Drop(drop) => (&drop.source, drop.frame),
    };
    if !allowed
        || !focused
        || !source.same_identity(&document.document.text)
        || frame.saturating_sub(previous_frame) > 1
    {
        clear(ui, widget);
        return;
    }
    if let State::Held(drag) = &mut state {
        ui.input_mut(|input| {
            drag.cancelled |=
                input.modifiers.shift || input.modifiers.alt || input.modifiers.mac_cmd;
            // Не удаляем движение мыши, отпускание и смену Ctrl: они нужны
            // для завершения жеста. Убираем лишь конкурирующий ввод.
            input.events.retain(|event| {
                let conflict = conflicting_input(event);
                drag.cancelled |= conflict;
                !conflict
            });
        });
        save(ui, widget, state);
    }
}

pub(in crate::ui::editor) fn take_drop(
    ui: &Ui,
    widget: Id,
    document: &EditorDocument,
    allowed: bool,
    selection: Option<CCursorRange>,
) -> Option<DropPlan> {
    let State::Drop(drop) = load(ui, widget)? else {
        return None;
    };
    if ui.ctx().cumulative_frame_nr() <= drop.frame {
        return None;
    }
    clear(ui, widget);
    if allowed
        && drop.source.same_identity(&document.document.text)
        && selection == Some(drop.range)
        && ui.input(|input| input.focused && !input.pointer.any_pressed())
    {
        Some(drop.plan)
    } else {
        None
    }
}

fn selected_bounds(
    galley: &Galley,
    origin: Pos2,
    point: Pos2,
    range: CCursorRange,
    newline_width: f32,
) -> bool {
    let [start, end] = range
        .sorted_cursors()
        .map(|cursor| galley.layout_from_cursor(cursor));
    let local = point - origin + vec2(galley.rect.left(), 0.);
    let Some((index, row)) = galley
        .rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.rect().top() <= local.y && local.y < row.rect().bottom())
    else {
        return false;
    };
    if !(start.row..=end.row).contains(&index) {
        return false;
    }
    let left = if start.row == index {
        row.x_offset(start.column)
    } else {
        0.
    };
    let right = if end.row == index {
        row.x_offset(end.column)
    } else {
        row.size.x
            + if row.ends_with_newline {
                newline_width
            } else {
                0.
            }
    };
    let x = local.x - row.pos.x;
    left <= x && x < right
}

fn allowed_press(modifiers: Modifiers) -> bool {
    !modifiers.shift && !modifiers.alt && !modifiers.mac_cmd
}

fn set_selection(ui: &Ui, edit: &mut TextEditOutput, range: CCursorRange, commands_before: usize) {
    if edit.state.cursor.char_range() != Some(range) {
        edit.state.cursor.set_char_range(Some(range));
        edit.cursor_range = Some(range);
        edit.state.clone().store(ui.ctx(), edit.response.id);
    } else {
        // TextEditOutput.cursor_range может отражать клавиатурный ввод до мыши.
        edit.cursor_range = Some(range);
    }
    // Native TextEdit на release мог объявить свой временный диапазон PRIMARY.
    // Перетаскивание в MS Studio не использует внешний буфер обмена.
    ui.output_mut(|output| {
        let start = commands_before.min(output.commands.len());
        let mut i = 0;
        output.commands.retain(|command| {
            let remove = i >= start && matches!(command, OutputCommand::TextSelectionSettled(_));
            i += 1;
            !remove
        });
    });
}

fn byte_at(text: &str, cursor: CCursor) -> usize {
    text.char_indices()
        .nth(cursor.index.0)
        .map_or(text.len(), |(byte, _)| byte)
}

fn cursor_at(edit: &TextEditOutput, point: Pos2) -> CCursor {
    edit.galley
        .cursor_from_pos(point - edit.galley_pos + vec2(edit.galley.rect.left(), 0.))
}

fn source_contains(range: CCursorRange, cursor: CCursor) -> bool {
    let [start, end] = range.sorted_cursors();
    start.index <= cursor.index && cursor.index <= end.index
}

/// TextEdit схлопывает старый диапазон на press и растягивает новый на drag.
/// Сохраняем исходный только для жеста, реально начавшегося на выделенных глифах.
pub(in crate::ui::editor) fn observe(
    ui: &Ui,
    edit: &mut TextEditOutput,
    document: &EditorDocument,
    before: Option<CCursorRange>,
    commands_before: usize,
    allowed: bool,
) -> Observation {
    let widget = edit.response.id;
    if !allowed
        || edit.response.changed()
        || !ui.input(|input| input.focused)
        || eframe::egui::Popup::is_any_open(ui.ctx())
    {
        clear(ui, widget);
        return Observation::default();
    }
    let current_frame = ui.ctx().cumulative_frame_nr();
    let primary = PointerButton::Primary;
    let (press, release, ambiguous, during, pointer, down, moved, modifiers, conflict) =
        ui.input(|input| {
            let mut press = None;
            let mut release = None;
            let mut ambiguous = false;
            for (index, event) in input.events.iter().enumerate() {
                if let Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers,
                } = event
                {
                    let slot = if *pressed { &mut press } else { &mut release };
                    ambiguous |= slot.replace((index, *pos, *modifiers)).is_some();
                }
            }
            ambiguous |= press
                .zip(release)
                .is_some_and(|(press, release)| press.0 > release.0);
            (
                press.map(|(_, pos, mods)| (pos, mods)),
                release.map(|(_, pos, mods)| (pos, mods)),
                ambiguous,
                press.map_or(0, |event| event.0 + 1)
                    ..release.map_or(input.events.len(), |event| event.0),
                input.pointer.interact_pos(),
                input.pointer.button_down(primary),
                input.pointer.is_moving(),
                input.modifiers,
                input.events.iter().any(conflicting_input),
            )
        });
    let old = load(ui, widget);
    let was_held = matches!(&old, Some(State::Held(_)));
    if ambiguous || (was_held && press.is_some()) {
        if let Some(State::Held(drag)) = old
            && drag.source.same_identity(&document.document.text)
        {
            clear(ui, widget);
            set_selection(ui, edit, drag.range, commands_before);
            return Observation {
                owned: true,
                ..Default::default()
            };
        }
        clear(ui, widget);
        return Observation::default();
    }
    let contains =
        |point| ui.clip_rect().contains(point) && edit.response.interact_rect.contains(point);
    let mut drag = match old {
        Some(State::Held(drag))
            if drag.source.same_identity(&document.document.text)
                && current_frame.saturating_sub(drag.frame) <= 1 =>
        {
            Some(drag)
        }
        _ => None,
    };
    if let Some((at, mods)) = press {
        // Геометрия release сама не доказывает захват press: поверх
        // TextEdit может находиться плавающая полоса прокрутки.
        let owns = edit.response.is_pointer_button_down_on()
            || edit.response.clicked_by(primary)
            || edit.response.drag_stopped_by(primary);
        let repeated = super::pointer::recent_double_click(ui, widget, at);
        let link = mods.ctrl
            && document.document.analysis().is_some()
            && links::hit(
                &edit.galley,
                0,
                document.document.links(),
                edit.galley_pos,
                ui.clip_rect(),
                at,
            )
            .is_some();
        let newline = ui.fonts_mut(|fonts| {
            fonts.glyph_width(
                &eframe::egui::FontId::monospace(crate::theme::metrics::BODY_SIZE),
                'M',
            )
        });
        drag = before
            .filter(|range| {
                !range.is_empty()
                    && owns
                    && !repeated
                    && !link
                    && allowed_press(mods)
                    && !conflict
                    && contains(at)
                    && selected_bounds(&edit.galley, edit.galley_pos, at, *range, newline)
            })
            .map(|range| Drag {
                source: document.document.text.clone(),
                range,
                press: at,
                frame: current_frame,
                dragging: false,
                cancelled: false,
            });
    }
    let Some(mut drag) = drag else {
        if was_held {
            clear(ui, widget);
        }
        return Observation::default();
    };
    let point = release.map(|(at, _)| at).or(pointer);
    let max_dist = ui
        .ctx()
        .options(|options| options.input_options.max_click_dist);
    drag.dragging |= ui.input(|input| {
        input.events[during.clone()].iter().any(|event| {
            matches!(
                event, Event::PointerMoved(pos) if pos.distance(drag.press) > max_dist
            )
        })
    }) || point.is_some_and(|at| at.distance(drag.press) > max_dist);
    drag.frame = current_frame;
    drag.cancelled |= release.is_some_and(|(_, mods)| !allowed_press(mods));
    let copy = release.map_or(modifiers.ctrl, |(_, mods)| mods.ctrl);
    if release.is_some() || !down {
        // При повторном быстром щелчке оставляем нативное double/triple-click.
        // В этот момент пользователю не нужно отдельное перемещение текста.
        if !drag.dragging
            && !drag.cancelled
            && (edit.response.double_clicked_by(primary)
                || edit.response.triple_clicked_by(primary))
        {
            clear(ui, widget);
            return Observation::default();
        }
        let mut range = drag.range;
        if !drag.cancelled
            && let Some(at) = point
        {
            if drag.dragging {
                if release.is_some() && contains(at) {
                    let target = cursor_at(edit, at);
                    let [start, end] = range
                        .sorted_cursors()
                        .map(|cursor| byte_at(&drag.source, cursor));
                    if let Some(plan) = operation::drop_plan(
                        &drag.source,
                        start..end,
                        byte_at(&drag.source, target),
                        copy,
                    ) {
                        save(
                            ui,
                            widget,
                            State::Drop(Pending {
                                source: drag.source.clone(),
                                range,
                                frame: current_frame,
                                plan,
                            }),
                        );
                        ui.ctx().request_repaint();
                        set_selection(ui, edit, range, commands_before);
                        return Observation {
                            owned: true,
                            ..Default::default()
                        };
                    }
                }
            } else if release.is_some() && contains(at) {
                range = CCursorRange::one(cursor_at(edit, at));
            }
        }
        clear(ui, widget);
        set_selection(ui, edit, range, commands_before);
        return Observation {
            owned: true,
            ..Default::default()
        };
    }
    let target = (!drag.cancelled && drag.dragging)
        .then_some(point)
        .flatten()
        .filter(|at| contains(*at))
        .map(|at| cursor_at(edit, at))
        .filter(|target| !source_contains(drag.range, *target));
    if drag.dragging
        && !drag.cancelled
        && let Some(at) = point.filter(|at| contains(*at))
    {
        auto_scroll(ui, edit, at);
    }
    set_selection(ui, edit, drag.range, commands_before);
    if moved {
        ui.ctx().request_repaint();
    }
    let observation = Observation {
        owned: true,
        target,
        dragging: drag.dragging && !drag.cancelled,
        copy,
    };
    save(ui, widget, State::Held(drag));
    observation
}

fn auto_scroll(ui: &Ui, edit: &TextEditOutput, pointer: Pos2) {
    let clip = ui.clip_rect();
    let body = edit.galley.rect.translate(edit.galley_pos.to_vec2());
    let edge = 14.;
    let axis = |v: f32, min: f32, max: f32, text_min: f32, text_max: f32| {
        if v < min + edge && text_min < min - 1. {
            1. + min + edge - v
        } else if v > max - edge && text_max > max + 1. {
            -1. - (v - (max - edge))
        } else {
            0.
        }
    };
    let delta = vec2(
        axis(
            pointer.x,
            clip.left(),
            clip.right(),
            body.left(),
            body.right(),
        ),
        axis(
            pointer.y,
            clip.top(),
            clip.bottom(),
            body.top(),
            body.bottom(),
        ),
    );
    if delta != eframe::egui::Vec2::ZERO {
        ui.scroll_with_delta_animation(delta, eframe::egui::style::ScrollAnimation::none());
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(32));
    }
}

impl Observation {
    pub fn dragging(self) -> bool {
        self.dragging
    }
}

pub(in crate::ui::editor) fn paint(
    ui: &Ui,
    edit: &TextEditOutput,
    observation: Observation,
    rgb: Color32,
) {
    if !observation.owned {
        return;
    }
    if observation.dragging {
        let cursor = if observation.target.is_none() {
            CursorIcon::NoDrop
        } else if observation.copy {
            CursorIcon::Copy
        } else {
            CursorIcon::Move
        };
        ui.ctx().set_cursor_icon(cursor);
        if let Some(target) = observation.target {
            let caret = edit
                .galley
                .pos_from_cursor(target)
                .translate(edit.galley_pos.to_vec2());
            ui.painter().line_segment(
                [
                    pos2(caret.left(), caret.top()),
                    pos2(caret.left(), caret.bottom()),
                ],
                Stroke::new(1.5, rgb),
            );
        }
    }
}
