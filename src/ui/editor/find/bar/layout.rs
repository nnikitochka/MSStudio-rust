//! Геометрия Islands SearchReplaceWrapper/SearchTextArea при обычной плотности.
use eframe::egui::{Rect, pos2, vec2};

use crate::theme::metrics;

const ROW: f32 = metrics::FIND_ROW_HEIGHT;
const BUTTON: f32 = metrics::FIND_BUTTON_SIZE;
const VERTICAL: f32 = metrics::FIND_WRAPPER_VERTICAL_INSET;
const SPLIT_GAP: f32 = 7.; // OnePixelSplitter + правый FlowLayout inset 6.
const FIELD_MIN: f32 = 280.; // viewport 150 + встроенные значки и поля.

#[derive(Clone, Copy)]
pub(super) struct Field {
    pub frame: Rect,
    pub text: Rect,
    pub magnifier: Option<Rect>,
    pub clear: Option<Rect>,
    pub case: Option<Rect>,
    pub words: Option<Rect>,
}

impl Field {
    fn new(wrapper: Rect, options: bool) -> Self {
        let inset = metrics::FIND_FIELD_INSET.min(wrapper.width() * 0.1);
        let frame = wrapper.shrink2(vec2(inset, metrics::FIND_FIELD_INSET));
        let margin = 3_f32.min(frame.width() * 0.08);
        let mut left = frame.left() + margin;
        let mut right = frame.right() - margin;
        let words = options.then(|| {
            right -= BUTTON + 2.;
            cell(right, frame.center().y, BUTTON)
        });
        let case = options.then(|| {
            right -= BUTTON + 4.;
            cell(right, frame.center().y, BUTTON)
        });
        // Clear имеет зарезервированное место, не двигая текст при наборе.
        let clear = (right - left >= 60.).then(|| {
            right -= BUTTON + 8.;
            cell(right, frame.center().y, BUTTON)
        });
        let magnifier = (right - left >= 72.).then(|| {
            let at = cell(left + 3., frame.center().y, BUTTON);
            left += BUTTON + 14.;
            at
        });
        let text = Rect::from_min_max(
            pos2(left, frame.top() + 2.),
            pos2(right.max(left), frame.bottom() - 2.),
        );
        Self {
            frame,
            text,
            magnifier,
            clear,
            case,
            words,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Splitter {
    pub hit: Rect,
    pub width: f32,
    pub min: f32,
    pub max: f32,
}

pub(super) struct Geometry {
    pub area: Rect,
    pub outer: Rect,
    pub mode: Option<Rect>,
    pub query: Field,
    pub replacement: Option<Field>,
    pub status: Rect,
    pub previous: Rect,
    pub next: Rect,
    pub close: Rect,
    pub compact_case: Option<Rect>,
    pub compact_words: Option<Rect>,
    pub replace: Option<Rect>,
    pub replace_all: Option<Rect>,
    pub splitter: Option<Splitter>,
}

fn cell(left: f32, middle: f32, width: f32) -> Rect {
    Rect::from_min_size(
        pos2(left, middle - BUTTON * 0.5),
        vec2(width.max(0.), BUTTON),
    )
}

fn row(left: f32, right: f32, top: f32) -> Rect {
    Rect::from_min_max(pos2(left, top), pos2(right.max(left), top + ROW))
}

fn replace_controls(left: f32, right: f32, top: f32, widths: [f32; 2]) -> (Rect, Rect) {
    let available = (right - left).max(0.);
    let gap = 4_f32.min(available * 0.1);
    let scale = ((available - gap) / (widths[0] + widths[1])).clamp(0., 1.);
    let center = top + ROW * 0.5;
    let first = Rect::from_center_size(
        pos2(left + widths[0] * scale * 0.5, center),
        vec2(widths[0] * scale, 28.),
    );
    let second = Rect::from_min_size(
        pos2(first.right() + gap, center - 14.),
        vec2(widths[1] * scale, 28.),
    );
    (first, second)
}

impl Geometry {
    pub fn new(
        body: Rect,
        editable: bool,
        replacing: bool,
        preferred_width: Option<f32>,
        status_width: f32,
        replace_widths: [f32; 2],
    ) -> Self {
        let margin = metrics::FIND_WRAPPER_INSET.min(body.width() * 0.15);
        let left = body.left() + margin;
        let right = (body.right() - margin).max(left);
        let width = right - left;
        let y = body.top() + VERTICAL;
        let mid = y + ROW * 0.5;
        let mode_width = if editable { BUTTON + 6. } else { 0. };
        let search_tools = status_width + BUTTON * 3. + 4.;
        let replace_tools = replace_widths[0] + replace_widths[1] + 4.;
        // Резервируем правую панель по более длинной из двух полос;
        // пропорция первого показа 0.33, затем KEEP_FIRST_SIZE.
        let min_tools = if replacing {
            search_tools.max(replace_tools)
        } else {
            search_tools
        };
        let max_field = width - mode_width - SPLIT_GAP - min_tools;
        let normal = max_field >= FIELD_MIN;
        let paint_margin = metrics::FIND_WRAPPER_PAINT_INSET.min(margin);

        let area = |rows: f32| {
            body.with_max_y((body.top() + 2. * VERTICAL + rows * ROW).min(body.bottom()))
        };
        let outer = |area: Rect| area.shrink2(vec2(paint_margin, 0.));

        if normal {
            let field_width = preferred_width
                .unwrap_or((width - mode_width) * 0.33)
                .clamp(FIELD_MIN, max_field);
            let mode = editable.then(|| cell(left + 3., y + 16., BUTTON));
            let field_left = left + mode_width;
            let field_right = field_left + field_width;
            let query = Field::new(row(field_left, field_right, y), true);
            let tools = field_right + SPLIT_GAP;
            let status = row(tools, tools + status_width, y);
            let previous = cell(status.right() + 2., mid, BUTTON);
            let next = cell(previous.right() + 2., mid, BUTTON);
            let close = cell(right - BUTTON, mid, BUTTON);
            let replacement =
                replacing.then(|| Field::new(row(field_left, field_right, y + ROW), false));
            let (replace, replace_all) = replace_controls(tools, right, y + ROW, replace_widths);
            let area = area(if replacing { 2. } else { 1. });
            let split_y = if replacing { y + ROW * 2. } else { y + ROW };
            let splitter = Splitter {
                hit: Rect::from_min_max(
                    pos2(field_right, y),
                    pos2(field_right + SPLIT_GAP, split_y),
                ),
                width: field_width,
                min: FIELD_MIN,
                max: max_field,
            };
            Self {
                area,
                outer: outer(area),
                mode,
                query,
                replacement,
                status,
                previous,
                next,
                close,
                compact_case: None,
                compact_words: None,
                replace: replacing.then_some(replace),
                replace_all: replacing.then_some(replace_all),
                splitter: Some(splitter),
            }
        } else {
            // Узкий редактор: элементы не накладываются друг на друга.
            // Верхний ряд оставляем запросу, второй — навигации и при
            // необходимости опциям. При Ctrl+R аналогично поле и кнопки.
            let mode_width = if editable {
                (BUTTON + 6.).min(width * 0.2)
            } else {
                0.
            };
            let close_width = BUTTON.min(width * 0.2);
            let mode = editable.then(|| cell(left, mid, mode_width));
            let close = cell(right - close_width, mid, close_width);
            let field_left = left + mode_width;
            let field_right = right - close_width;
            let embedded = field_right - field_left >= 180.;
            let query = Field::new(row(field_left, field_right, y), embedded);
            let actions = if embedded { 2. } else { 4. };
            let btn = BUTTON.min(width / actions);
            let status_width = status_width.min((width - actions * btn).max(0.));
            let status = row(left, left + status_width, y + ROW);
            let nav_mid = mid + ROW;
            let mut cursor = status.right();
            let compact_case = (!embedded).then(|| {
                let rect = cell(cursor, nav_mid, btn);
                cursor += btn;
                rect
            });
            let compact_words = (!embedded).then(|| {
                let rect = cell(cursor, nav_mid, btn);
                cursor += btn;
                rect
            });
            let previous = cell(cursor, nav_mid, btn);
            let next = cell(previous.right(), nav_mid, btn);
            let replacement = replacing.then(|| Field::new(row(left, right, y + 2. * ROW), false));
            let (replace, replace_all) =
                replace_controls(left, right, y + 3. * ROW, replace_widths);
            let area = area(if replacing { 4. } else { 2. });
            Self {
                area,
                outer: outer(area),
                mode,
                query,
                replacement,
                status,
                previous,
                next,
                close,
                compact_case,
                compact_words,
                replace: replacing.then_some(replace),
                replace_all: replacing.then_some(replace_all),
                splitter: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_rows_and_narrow_controls_keep_independent_bounds() {
        for width in [30., 96., 180., 280., 450., 680., 1200.] {
            for replacing in [false, true] {
                let body = Rect::from_min_size(pos2(40., 100.), vec2(width, 420.));
                let g = Geometry::new(body, true, replacing, None, 96., [80., 100.]);
                assert!(body.contains_rect(g.area));
                let expected = if g.splitter.is_some() {
                    if replacing { 78. } else { 44. }
                } else if replacing {
                    146.
                } else {
                    78.
                };
                assert_eq!(g.area.height(), expected);
                assert_eq!(g.query.frame.height(), 28.);
                let mut controls = vec![g.query.text, g.close, g.previous, g.next, g.status];
                controls.extend(
                    [
                        g.mode,
                        g.query.magnifier,
                        g.query.clear,
                        g.query.case,
                        g.query.words,
                        g.compact_case,
                        g.compact_words,
                        g.replace,
                        g.replace_all,
                    ]
                    .into_iter()
                    .flatten(),
                );
                if let Some(field) = g.replacement {
                    controls.push(field.text);
                    controls.extend([field.magnifier, field.clear].into_iter().flatten());
                }
                for (i, a) in controls.iter().enumerate() {
                    assert!(g.area.contains_rect(*a), "width {width}, {a:?}");
                    for b in &controls[i + 1..] {
                        assert!(!a.intersect(*b).is_positive(), "width {width}: {a:?} {b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn field_stays_fixed_until_space_is_insufficient_then_restores() {
        let body = |width| Rect::from_min_size(pos2(0., 0.), vec2(width, 420.));
        let wide = Geometry::new(body(1100.), true, false, Some(360.), 96., [80., 100.]);
        let medium = Geometry::new(body(780.), true, false, Some(360.), 96., [80., 100.]);
        let narrow = Geometry::new(body(340.), true, false, Some(360.), 96., [80., 100.]);
        assert_eq!(wide.splitter.unwrap().width, 360.);
        assert_eq!(medium.splitter.unwrap().width, 360.);
        assert!(narrow.splitter.is_none());
        assert_eq!(
            Geometry::new(body(1100.), true, false, Some(360.), 96., [80., 100.])
                .splitter
                .unwrap()
                .width,
            360.
        );
    }
}
