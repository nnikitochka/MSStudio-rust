//! Визуальный слой выделения редактора. TextEdit по-прежнему обрабатывает
//! мышь, клавиатуру, буфер обмена, IME и историю; заменяется только его фигура текста.
pub(super) mod dnd;
pub(super) mod expand;
pub(super) mod keys;
pub(super) mod pointer;

use std::sync::Arc;

use eframe::egui::{
    Color32, Galley, Pos2, Rect, Shape, Ui,
    epaint::{Mesh, Vertex, WHITE_UV},
    layers::ShapeIdx,
    pos2,
    text::{CCursor, CCursorRange},
    text_edit::{TextEditOutput, TextEditState},
    vec2,
};

pub(super) fn navigate(
    ui: &Ui,
    id: eframe::egui::Id,
    state: &mut TextEditState,
    galley: &Galley,
    document: &crate::workspace::PreviewText,
    commands: &[keys::Command],
) -> Option<(CCursor, f32)> {
    if commands.is_empty() {
        return None;
    }
    let row = crate::theme::metrics::EDITOR_LINE_HEIGHT;
    let page = (ui.clip_rect().height() / row).floor().max(1.) * row;
    let mut range = state.cursor.range(galley).unwrap_or_default();
    let mut trace = expand::saved(ui.ctx(), id, range);
    let mut scroll = 0.;
    let mut navigated = false;
    for command in commands {
        match *command {
            keys::Command::Move(key, modifiers) => {
                trace = None;
                scroll +=
                    keys::apply_motion(ui.ctx().os(), galley, &mut range, key, modifiers, page);
                navigated = true;
            }
            keys::Command::Expand { shrink } => {
                navigated |= expand::step(document, &mut range, &mut trace, shrink);
                scroll = 0.;
            }
            keys::Command::Diagnostic(direction) => {
                if eframe::egui::Popup::is_any_open(ui.ctx()) {
                    continue;
                }
                let displayed_caret = trace.map_or(range.primary, expand::Expansion::anchor);
                let caret = document
                    .text
                    .char_indices()
                    .nth(displayed_caret.index.0)
                    .map_or(document.text.len(), |(byte, _)| byte);
                if let Some(byte) =
                    crate::presentation::diagnostic::target_byte(document, caret, direction)
                {
                    if byte != caret {
                        range =
                            CCursorRange::one(CCursor::new(document.text[..byte].chars().count()));
                        trace = None;
                    }
                    // Одна ошибка при повторном F2 остаётся выбранной точкой:
                    // раскрываем её, но не теряем существующее выделение.
                    navigated = true;
                    scroll = 0.;
                }
            }
            keys::Command::Copy => super::editable::editing::copy(ui, galley.text(), range),
        }
    }
    expand::store(ui.ctx(), id, trace);
    if navigated {
        state.cursor.set_char_range(Some(range));
        state.clone().store(ui.ctx(), id);
        return Some((expand::anchor(ui.ctx(), id, range), scroll));
    }
    None
}

pub(super) fn paint_start(ui: &Ui) -> ShapeIdx {
    ui.ctx()
        .graphics_mut(|layers| layers.entry(ui.layer_id()).next_idx())
}

/// Меняем только фигуру, которую только что добавил TextEdit, и сохраняем её clip
/// и положение. Исходная раскладка не содержит ни синей заливки egui, ни
/// однотонного цвета текста выделения. Каретка и IME остаются в штатном слое.
pub(super) fn replace_paint(
    ui: &Ui,
    start: ShapeIdx,
    edit: &TextEditOutput,
    original: Arc<Galley>,
    range: Option<CCursorRange>,
    fill: Color32,
    newline_width: f32,
) {
    let native_painted_selection = !Arc::ptr_eq(&edit.galley, &original);
    if range.is_none() && !native_painted_selection {
        return;
    }
    let ppp = ui.pixels_per_point();
    let opacity = ui.opacity();
    ui.ctx().graphics_mut(|layers| {
        let list = layers.entry(ui.layer_id());
        for index in start.0..list.next_idx().0 {
            let mut found = false;
            list.mutate_shape(ShapeIdx(index), |shape| {
                let Shape::Text(text) = &shape.shape else {
                    return;
                };
                if !Arc::ptr_eq(&text.galley.job, &edit.galley.job) {
                    return;
                }
                let mut text = text.clone();
                if native_painted_selection {
                    text.galley = original.clone();
                    // Глифы возвращены до применения прозрачности painter.
                    text.opacity_factor *= opacity;
                }
                let mesh = range.map(|range| {
                    selection_mesh(
                        &original,
                        range,
                        text.pos,
                        shape.clip_rect,
                        fill.gamma_multiply(opacity),
                        newline_width,
                        ppp,
                    )
                });
                shape.shape = if let Some(mesh) = mesh.filter(|mesh| !mesh.is_empty()) {
                    Shape::Vec(vec![Shape::mesh(mesh), Shape::Text(text)])
                } else {
                    Shape::Text(text)
                };
                found = true;
            });
            if found {
                break;
            }
        }
    });
}

const EDGE_EPSILON: f32 = 0.01;

/// Высота берётся из фактической раскладки, перенос даёт ширину одного `M`.
/// Строим только видимые строки, но учитываем соседние блоки за окном.
fn selection_mesh(
    galley: &Galley,
    range: CCursorRange,
    origin: Pos2,
    clip: Rect,
    color: Color32,
    newline_width: f32,
    pixels_per_point: f32,
) -> Mesh {
    let [start, end] = range
        .sorted_cursors()
        .map(|cursor| galley.layout_from_cursor(cursor));
    let row_rect = |index: usize| {
        if !(start.row..=end.row).contains(&index) {
            return None;
        }
        let row = galley.rows.get(index)?;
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
                    newline_width
                } else {
                    0.
                }
        };
        let min = origin + row.pos.to_vec2() + vec2(left, 0.);
        // Epaint округляет высоту строки отдельно от её позиции. На 125%
        // bottom, вычисленный по height(), может не совпасть с началом
        // следующей строки. Берём общий шов из позиций одной раскладки.
        let bottom = galley
            .rows
            .get(index + 1)
            .map_or_else(|| min.y + row.height(), |next| origin.y + next.pos.y);
        (left < right && min.y < bottom)
            .then(|| Rect::from_min_max(min, pos2(min.x + right - left, bottom)))
    };
    let first = galley
        .rows
        .partition_point(|row| row.pos.y + origin.y <= clip.top())
        .saturating_sub(1);
    let mut mesh = Mesh::default();
    for index in first.max(start.row)..=end.row {
        let Some(rect) = row_rect(index) else {
            continue;
        };
        if rect.top() > clip.bottom() {
            break;
        }
        let above = index.checked_sub(1).and_then(row_rect);
        let below = row_rect(index + 1);
        add_rounded_row(&mut mesh, rect, above, below, color, pixels_per_point);
    }
    mesh
}

pub(super) fn rounded_row_mesh(
    rect: Rect,
    above: Option<Rect>,
    below: Option<Rect>,
    color: Color32,
    pixels_per_point: f32,
) -> Mesh {
    let mut mesh = Mesh::default();
    add_rounded_row(&mut mesh, rect, above, below, color, pixels_per_point);
    mesh
}

fn add_rounded_row(
    mesh: &mut Mesh,
    rect: Rect,
    above: Option<Rect>,
    below: Option<Rect>,
    color: Color32,
    pixels_per_point: f32,
) {
    let radius = rect.height() / 6.;
    let corners = Corners {
        upper_left: corner(rect.left(), above, true, radius, rect.width()),
        upper_right: corner(rect.right(), above, false, radius, rect.width()),
        lower_left: corner(rect.left(), below, true, radius, rect.width()),
        lower_right: corner(rect.right(), below, false, radius, rect.width()),
    };
    add_row(mesh, rect, corners, color, 0.5 / pixels_per_point);
}

struct Corners {
    upper_left: f32,
    upper_right: f32,
    lower_left: f32,
    lower_right: f32,
}

// Положительный радиус срезает внешний угол, отрицательный создаёт
// вогнутый стык. У совпадающих соседних границ стык остаётся прямым.
fn corner(edge: f32, adjacent: Option<Rect>, left: bool, radius: f32, width: f32) -> f32 {
    let radius = adjacent.map_or(radius, |adjacent| {
        let delta = if left {
            adjacent.left() - edge
        } else {
            edge - adjacent.right()
        };
        if delta.abs() < EDGE_EPSILON {
            0.
        } else if delta.abs() < radius * 2. {
            delta / 2.
        } else if adjacent.left() + EDGE_EPSILON < edge && edge < adjacent.right() - EDGE_EPSILON {
            -radius
        } else {
            radius
        }
    });
    radius.min(width / 2.)
}

/// Как в SelectionLinePainter IDEA: высота всех квадратичных дуг — H/6,
/// даже когда горизонтальный радиус на узкой ступени сокращён. Знак определяет
/// выпуклый или вогнутый угол; полосы стыкуются по общей границе без зазора.
fn add_row(mesh: &mut Mesh, rect: Rect, corners: Corners, color: Color32, feather: f32) {
    const CURVE_STEPS: usize = 8;
    let run = rect.height() / 6.;
    let offsets = (0..=CURVE_STEPS).map(|step| run * (step as f32 / CURVE_STEPS as f32).powi(2));
    let levels = offsets
        .clone()
        .chain(offsets.rev().map(|depth| rect.height() - depth));
    let bend = |offset: f32, depth: f32| offset * (1. - (depth / run).min(1.).sqrt()).powi(2);
    let mut previous = None;
    let mut previous_depth = -1.;
    for depth in levels {
        if depth <= previous_depth {
            continue;
        }
        previous_depth = depth;
        let bottom = rect.height() - depth;
        let left = rect.left() + bend(corners.upper_left, depth) + bend(corners.lower_left, bottom);
        let right =
            rect.right() - bend(corners.upper_right, depth) - bend(corners.lower_right, bottom);
        let y = rect.top() + depth;
        let index = mesh.vertices.len() as u32;
        let inner = feather.min((right - left).max(0.) / 2.);
        for (x, color) in [
            (left - feather, Color32::TRANSPARENT),
            (left + inner, color),
            (right - inner, color),
            (right + feather, Color32::TRANSPARENT),
        ] {
            mesh.vertices.push(Vertex {
                pos: pos2(x, y),
                uv: WHITE_UV,
                color,
            });
        }
        if let Some(previous) = previous {
            for i in 0..3 {
                mesh.add_triangle(previous + i, previous + i + 1, index + i);
                mesh.add_triangle(index + i, previous + i + 1, index + i + 1);
            }
        }
        previous = Some(index);
    }
}

#[cfg(test)]
mod tests;
