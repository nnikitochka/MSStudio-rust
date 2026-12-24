//! Дополнение штатного TextEdit: двойной щелчок выбирает числовой токен,
//! тройной щелчок/drag — целую строку с LF.
use eframe::egui::{
    Galley, Id, OutputCommand, PointerButton, Pos2, Ui,
    text::{CCursor, CCursorRange},
    text_edit::TextEditOutput,
    vec2,
};

#[derive(Clone, Copy)]
enum Gesture {
    DoubleClick { at: Pos2, time: f64 },
    Lines(CCursorRange),
}

pub(in crate::ui::editor) fn release(data: &mut eframe::egui::util::IdTypeMap, id: Id) {
    data.remove::<Gesture>(id.with("editor-line-selection"));
}

fn row_range(galley: &Galley, origin: Pos2, at: Pos2) -> CCursorRange {
    let pointer = galley.cursor_from_pos(at - origin + vec2(galley.rect.left(), 0.));
    let start = galley.cursor_begin_of_row(&pointer);
    let end = galley.cursor_end_of_row(&pointer);
    let row = &galley.rows[galley.layout_from_cursor(pointer).row];
    CCursorRange::two(start, end + usize::from(row.ends_with_newline))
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
        let current = row_at(pos);
        if current.secondary.index < anchor.secondary.index {
            CCursorRange::two(anchor.primary, current.secondary)
        } else {
            CCursorRange::two(anchor.secondary, current.primary)
        }
    } else if edit.response.triple_clicked_by(button) {
        // Пакет с прижатием и отпусканием в одном кадре.
        row_at(pos)
    } else {
        return None;
    };
    Some(set_range(ui, edit, commands_before, released, range))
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
    }
    range.primary
}
