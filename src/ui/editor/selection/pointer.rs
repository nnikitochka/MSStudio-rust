//! Дополнение штатного TextEdit: двойной щелчок выбирает числовой токен,
//! тройной щелчок/drag — целую строку с LF.
use eframe::egui::{
    Event, Galley, Id, OutputCommand, PointerButton, Pos2, Response, Ui,
    text::{CCursor, CCursorRange},
    text_edit::TextEditOutput,
    vec2,
};

#[derive(Clone, Copy)]
enum Gesture {
    DoubleClick { at: Pos2, time: f64 },
    Lines(CCursorRange),
    GutterLines { anchor: CCursorRange, frame: u64 },
    GutterSettled { range: CCursorRange, frame: u64 },
}

pub(in crate::ui::editor) fn release(data: &mut eframe::egui::util::IdTypeMap, id: Id) {
    data.remove::<Gesture>(id.with("editor-line-selection"));
}

pub(super) fn recent_double_click(ui: &Ui, widget: Id, pos: Pos2) -> bool {
    let old = ui
        .ctx()
        .data_mut(|data| data.get_temp::<Gesture>(widget.with("editor-line-selection")));
    let time = ui.input(|input| input.time);
    matches!(old, Some(Gesture::DoubleClick { at, time: previous }) if ui.ctx().options(|options| {
        time - previous < options.input_options.max_double_click_delay
            && at.distance(pos) < options.input_options.max_click_dist
    }))
}

fn row_range(galley: &Galley, origin: Pos2, at: Pos2) -> CCursorRange {
    let pointer = galley.cursor_from_pos(at - origin + vec2(galley.rect.left(), 0.));
    let start = galley.cursor_begin_of_row(&pointer);
    let end = galley.cursor_end_of_row(&pointer);
    let row = &galley.rows[galley.layout_from_cursor(pointer).row];
    CCursorRange::two(start, end + usize::from(row.ends_with_newline))
}

fn extend_lines(anchor: CCursorRange, current: CCursorRange) -> CCursorRange {
    if current.secondary.index < anchor.secondary.index {
        CCursorRange::two(anchor.primary, current.secondary)
    } else {
        CCursorRange::two(anchor.secondary, current.primary)
    }
}

fn number_range(
    galley: &Galley,
    origin: Pos2,
    at: Pos2,
    document: &crate::workspace::PreviewText,
) -> Option<CCursorRange> {
    let analysis = document.analysis()?;
    let pos = at - origin + vec2(galley.rect.left(), 0.);
    let cursor = galley.cursor_from_pos(pos);
    let location = galley.layout_from_cursor(cursor);
    if location.row >= document.line_count() {
        return None;
    }
    let line = document.line_range(location.row);
    let source = &document.text[line.clone()];
    let column = location.column.0;
    let byte = line.start
        + source
            .char_indices()
            .nth(column)
            .map_or(source.len(), |(i, _)| i);
    let number = analysis.number_at(byte)?;
    let start = number.start.checked_sub(line.start)?;
    let literal = source.get(start..number.end.checked_sub(line.start)?)?;
    // Properties включает конечные пробелы в цветовой диапазон значения,
    // но они не являются частью числа при щелчке.
    let literal = literal.trim_end_matches([' ', '\t', '\x0c']);
    let row_start = cursor.index.0 - column;
    let start = CCursor::new(row_start + source[..start].chars().count());
    let end = start + literal.chars().count();
    let left = galley.pos_from_cursor(start);
    let right = galley.pos_from_cursor(end);
    // Ближайшая позиция каретки может попасть на границу соседней запятой
    // или пробела. Подтверждаем попадание в отрисованную ячейку числа.
    (left.top() <= pos.y && pos.y < left.bottom() && left.left() <= pos.x && pos.x < right.left())
        .then_some(CCursorRange::two(start, end))
}

pub(in crate::ui::editor) fn select(
    ui: &Ui,
    edit: &mut TextEditOutput,
    commands_before: usize,
    document: &crate::workspace::PreviewText,
) -> Option<CCursor> {
    let id = edit.response.id;
    let key = id.with("editor-line-selection");
    let button = PointerButton::Primary;
    let (pressed, down, released, time, modifiers) = ui.input(|input| {
        (
            input.pointer.button_pressed(button),
            input.pointer.button_down(button),
            input.pointer.button_released(button),
            input.time,
            input.modifiers,
        )
    });
    let old = ui.ctx().data_mut(|data| data.get_temp::<Gesture>(key));
    if edit.response.double_clicked_by(button)
        && modifiers.is_none()
        && let Some(at) = edit.response.interact_pointer_pos()
    {
        ui.ctx()
            .data_mut(|data| data.insert_temp(key, Gesture::DoubleClick { at, time }));
        // Если в том же пакете был ввод, снимок уже не относится к галлее.
        let range = (!edit.response.changed() && ui.clip_rect().contains(at))
            .then(|| number_range(&edit.galley, edit.galley_pos, at, document))
            .flatten()?;
        // Если DnD-кандидат на предыдущем press сохранял выделение,
        // TextEdit может считать этот диапазон уже отправленным в PRIMARY.
        // Явный двойной щелчок по числу снова подтверждает весь литерал.
        if released && edit.state.cursor.char_range() == Some(range) {
            settle(ui, edit, commands_before, range);
        }
        return Some(set_range(ui, edit, commands_before, released, range));
    }
    let pos = edit.response.interact_pointer_pos();
    let galley = &edit.galley;
    let row_at = |at| row_range(galley, edit.galley_pos, at);
    let anchor = if pressed {
        if modifiers.is_none()
            && edit.response.is_pointer_button_down_on()
            && let Some(Gesture::DoubleClick { at, time: previous }) = old
            && let Some(pos) = pos
            && ui.ctx().options(|options| {
                time - previous < options.input_options.max_double_click_delay
                    && at.distance(pos) < options.input_options.max_click_dist
            })
        {
            let anchor = row_at(pos);
            ui.ctx()
                .data_mut(|data| data.insert_temp(key, Gesture::Lines(anchor)));
            Some(anchor)
        } else {
            ui.ctx().data_mut(|data| release(data, id));
            None
        }
    } else if let Some(Gesture::Lines(anchor)) = old {
        if !down {
            ui.ctx().data_mut(|data| release(data, id));
        }
        (down || released).then_some(anchor)
    } else {
        None
    };
    if !modifiers.is_none() {
        return None;
    }
    let pos = pos?;
    let range = if let Some(anchor) = anchor {
        extend_lines(anchor, row_at(pos))
    } else if edit.response.triple_clicked_by(button) {
        // Пакет с прижатием и отпусканием в одном кадре.
        row_at(pos)
    } else {
        return None;
    };
    Some(set_range(ui, edit, commands_before, released, range))
}

/// Номера строк используют тот же диапазон галлеи, что тройной щелчок.
/// Захват начинается на press; после выхода мыши за поле anchor сохраняется.
pub(in crate::ui::editor) fn select_gutter(
    ui: &Ui,
    edit: &mut TextEditOutput,
    gutter: &Response,
    commands_before: usize,
) -> Option<CCursor> {
    let id = edit.response.id;
    let key = id.with("editor-line-selection");
    let button = PointerButton::Primary;
    let (focused, modifiers, pressed, down, released, press_pos, release_pos) = ui.input(|input| {
        let button_pos = |pressed| {
            input.events.iter().rev().find_map(|event| match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: state,
                    modifiers,
                } if *state == pressed && modifiers.is_none() => Some(*pos),
                _ => None,
            })
        };
        (
            input.focused,
            input.modifiers,
            input.pointer.button_pressed(button),
            input.pointer.button_down(button),
            input.pointer.button_released(button),
            button_pos(true),
            button_pos(false),
        )
    });
    let old = ui.ctx().data_mut(|data| data.get_temp::<Gesture>(key));
    let frame = ui.ctx().cumulative_frame_nr();
    if let Some(Gesture::GutterSettled {
        range,
        frame: previous,
    }) = old
    {
        // TextEdit запоминает отправленный диапазон до нашего изменения
        // на release. Его повторный отчёт в следующем кадре избыточен.
        if frame.saturating_sub(previous) == 1
            && !pressed
            && !down
            && !edit.response.changed()
            && edit.state.cursor.char_range() == Some(range)
        {
            let text = range.slice_str(edit.galley.text());
            ui.output_mut(|output| {
                if let Some(relative) = output.commands[commands_before..].iter().position(
                    |command| matches!(command, OutputCommand::TextSelectionSettled(value) if value == text),
                ) {
                    output.commands.remove(commands_before + relative);
                }
            });
        }
        ui.ctx().data_mut(|data| release(data, id));
    }
    // egui не считает press + move + release одного кадра drag. Для двух
    // событий внутри видимого gutter сохраняем собственную исходную позицию.
    let coalesced = pressed
        && released
        && gutter.contains_pointer()
        && press_pos.is_some_and(|position| gutter.interact_rect.contains(position))
        && release_pos.is_some_and(|position| gutter.interact_rect.contains(position));
    let owns_pointer = gutter.is_pointer_button_down_on()
        || gutter.clicked_by(button)
        || gutter.dragged_by(button)
        || gutter.drag_stopped_by(button)
        || coalesced;
    let at = if released {
        release_pos.or(gutter.interact_pointer_pos())
    } else {
        gutter.interact_pointer_pos()
    };
    let row_at = |position: Pos2| {
        // X не должен влиять на логическую строку даже при горизонтальной
        // прокрутке, выходе pointer вправо или непустом отступе строки.
        row_range(
            &edit.galley,
            edit.galley_pos,
            Pos2::new(edit.galley_pos.x, position.y),
        )
    };
    let anchor = if focused && modifiers.is_none() && !edit.response.changed() && owns_pointer {
        if pressed {
            press_pos
                .filter(|position| gutter.interact_rect.contains(*position))
                .map(row_at)
        } else if let Some(Gesture::GutterLines {
            anchor,
            frame: previous,
        }) = old
        {
            // Вернувшаяся после переключения вкладка не продолжает старый drag.
            (frame.saturating_sub(previous) <= 1 && (down || released)).then_some(anchor)
        } else {
            None
        }
    } else {
        None
    };
    let Some((anchor, position)) = anchor.zip(at) else {
        if matches!(old, Some(Gesture::GutterLines { .. })) {
            ui.ctx().data_mut(|data| release(data, id));
        }
        return None;
    };
    let range = extend_lines(anchor, row_at(position));
    let changed = edit.state.cursor.char_range() != Some(range);
    let cursor = set_range(ui, edit, commands_before, false, range);
    if released {
        settle(ui, edit, commands_before, range);
    }
    ui.ctx().data_mut(|data| {
        if down {
            data.insert_temp(key, Gesture::GutterLines { anchor, frame });
        } else if released && changed && !range.is_empty() {
            data.insert_temp(key, Gesture::GutterSettled { range, frame });
        } else {
            release(data, id);
        }
    });
    if down && !ui.clip_rect().y_range().contains(position.y) {
        ui.ctx().request_repaint();
    }
    Some(cursor)
}

fn set_range(
    ui: &Ui,
    edit: &mut TextEditOutput,
    commands_before: usize,
    released: bool,
    range: CCursorRange,
) -> CCursor {
    let id = edit.response.id;
    if edit.state.cursor.char_range() != Some(range) {
        edit.state.cursor.set_char_range(Some(range));
        edit.state.clone().store(ui.ctx(), id);
        edit.cursor_range = Some(range);
        if released {
            settle(ui, edit, commands_before, range);
        }
    }
    range.primary
}

fn settle(ui: &Ui, edit: &TextEditOutput, commands_before: usize, range: CCursorRange) {
    ui.ctx().request_repaint();
    // PRIMARY — тот же диапазон, что позже прочитает команда Copy.
    // Убираем лишь уведомление, добавленное этим TextEdit.
    ui.output_mut(|output| {
        if let Some(relative) = output.commands[commands_before..]
            .iter()
            .position(|command| matches!(command, OutputCommand::TextSelectionSettled(_)))
        {
            output.commands.remove(commands_before + relative);
        }
        if !range.is_empty() {
            output.commands.push(OutputCommand::TextSelectionSettled(
                range.slice_str(edit.galley.text()).to_owned(),
            ));
        }
    });
}
