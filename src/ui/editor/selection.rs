//! Визуальный слой выделения редактора. TextEdit по-прежнему обрабатывает
//! мышь, клавиатуру, буфер обмена, IME и историю; заменяется только его фигура текста.
mod keys;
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
    layout: impl FnOnce() -> Arc<Galley>,
) -> Option<(CCursor, f32)> {
    let keys = keys::take(ui);
    if keys.is_empty() {
        return None;
    }
    let galley = layout();
    let row = crate::theme::metrics::EDITOR_LINE_HEIGHT;
    let page = (ui.clip_rect().height() / row).floor().max(1.) * row;
    let (range, scroll) = keys::apply(
        ui.ctx().os(),
        &galley,
        state.cursor.range(&galley).unwrap_or_default(),
        &keys,
        page,
    );
    state.cursor.set_char_range(Some(range));
    state.clone().store(ui.ctx(), id);
    Some((range.primary, scroll))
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
    range: CCursorRange,
    fill: Color32,
    newline_width: f32,
) {
    if range.is_empty() {
        return;
    }
    let ppp = ui.pixels_per_point();
    let opacity = ui.opacity();
    let native_painted_selection = !Arc::ptr_eq(&edit.galley, &original);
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
                let fill = fill.gamma_multiply(opacity);
                let mesh = selection_mesh(
                    &original,
                    range,
                    text.pos,
                    shape.clip_rect,
                    fill,
                    newline_width,
                    ppp,
                );
                shape.shape = if mesh.is_empty() {
                    Shape::Text(text)
                } else {
                    Shape::Vec(vec![Shape::mesh(mesh), Shape::Text(text)])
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
        (left < right).then(|| {
            let min = origin + row.pos.to_vec2() + vec2(left, 0.);
            Rect::from_min_size(min, vec2(right - left, row.height()))
        })
    };
    let first = galley
        .rows
        .partition_point(|row| row.rect().bottom() + origin.y < clip.top());
    let mut mesh = Mesh::default();
    for index in first.max(start.row)..=end.row {
        let Some(rect) = row_rect(index) else {
            continue;
        };
        if rect.top() > clip.bottom() {
            break;
        }
        let above = index
            .checked_sub(1)
            .and_then(row_rect)
            .filter(|above| (above.bottom() - rect.top()).abs() < EDGE_EPSILON);
        let below =
            row_rect(index + 1).filter(|below| (below.top() - rect.bottom()).abs() < EDGE_EPSILON);
        let radius = rect.height() / 6.;
        let corners = Corners {
            upper_left: corner(rect.left(), above, true, radius, rect.width()),
            upper_right: corner(rect.right(), above, false, radius, rect.width()),
            lower_left: corner(rect.left(), below, true, radius, rect.width()),
            lower_right: corner(rect.right(), below, false, radius, rect.width()),
        };
        add_row(&mut mesh, rect, corners, color, 0.5 / pixels_per_point);
    }
    mesh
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
        } else if adjacent.left() < edge && edge < adjacent.right() {
            -radius
        } else {
            radius
        }
    });
    radius.min(width / 2.)
}

/// Строим небольшие полосы между уровнями квадратичных дуг. В отличие от
/// convex_polygon, такой mesh поддерживает и вогнутые ступени без швов между строк.
fn add_row(mesh: &mut Mesh, rect: Rect, corners: Corners, color: Color32, feather: f32) {
    let mut levels = [0.; 18];
    levels[1] = rect.height();
    for (i, radius) in [
        corners.upper_left,
        corners.upper_right,
        corners.lower_left,
        corners.lower_right,
    ]
    .into_iter()
    .enumerate()
    {
        for step in 1..=4 {
            // Отсчёт вдоль квадратичной дуги с контрольной точкой в углу.
            let depth = radius.abs() * (step as f32 / 4.).powi(2);
            levels[2 + 4 * i + step - 1] = if i < 2 { depth } else { rect.height() - depth };
        }
    }
    levels.sort_unstable_by(f32::total_cmp);
    let bend = |radius: f32, depth: f32| {
        if depth >= radius.abs() {
            0.
        } else {
            radius * (1. - (depth / radius.abs()).sqrt()).powi(2)
        }
    };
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
