//! Закреплённые заголовки не участвуют в layout/extent ScrollArea. На кадре
//! берём фактические координаты уже виртуализированных строк и текущую
//! проекцию свёрток. Обычная строка остаётся единственным редактируемым текстом.

use eframe::egui::{Color32, Id, Rect, Sense, Ui, pos2, vec2};
use msstudio::folding::{StickyIndex, StickyScope};
use std::ops::{Range, RangeInclusive};

use crate::{
    localization::Localization,
    presentation::{Action, EditorDocument},
    theme::{Palette, metrics},
};

use super::{color, folding, gutter::Gutter, viewport::CONTENT_TOP};

const MIN_SCOPE_ROWS: usize = 5;
const MAX_LINES: usize = 5;

/// Positions are in scroll-content coordinates, not physical document lines.
#[derive(Clone, Copy)]
pub(super) struct Coordinates<'a>(
    pub f32,
    pub Option<&'a super::viewport::row_geometry::Geometry>,
);
impl<'a> From<f32> for Coordinates<'a> {
    fn from(height: f32) -> Self {
        Self(height, None)
    }
}
impl Coordinates<'_> {
    fn top(self, row: usize) -> f32 {
        self.1.map_or(row as f32 * self.0, |g| g.top(row))
    }
    fn text_top(self, row: usize) -> f32 {
        self.1.map_or(row as f32 * self.0, |g| g.text_top(row))
    }
    fn containing(self, y: f32) -> usize {
        self.1
            .map_or_else(|| (y / self.0).floor() as usize, |g| g.row_at(y))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Candidate {
    row: usize,
    last: usize,
    anchor: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Slot {
    candidate: Candidate,
    y: f32,
    clip_top: f32,
}

pub(super) struct Layout {
    slots: Vec<Slot>,
    height: f32,
    row_height: f32,
    viewport: Rect,
    base_x: f32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            height: 0.,
            row_height: 0.,
            viewport: Rect::NOTHING,
            base_x: 0.,
        }
    }
}

impl Layout {
    /// Тот же расчёт, что у VisualStickyLines: один заголовок на видимую
    /// строку, внешние раньше внутренних, последний уходит под предыдущий.
    fn arrange<'a>(
        mut candidates: Vec<Candidate>,
        top: f32,
        height: f32,
        coords: impl Into<Coordinates<'a>>,
    ) -> (Vec<Slot>, f32) {
        let coords = coords.into();
        let h = coords.0;
        candidates.sort_unstable_by_key(|c| (c.row, std::cmp::Reverse(c.last), c.anchor));
        candidates.dedup_by_key(|c| c.row);
        let mut panel = 0.;
        let mut slots = Vec::new();
        if h <= 0. || 2. * h > height / 2. {
            return (slots, panel);
        }
        for c in candidates {
            if c.last.saturating_sub(c.row) + 1 < MIN_SCOPE_ROWS {
                continue;
            }
            let sticky_y = top + panel + h;
            let header_bottom = coords.text_top(c.row) + h;
            let scope_top = coords.text_top(c.last);
            let scope_bottom = scope_top + h;
            if header_bottom < sticky_y && sticky_y <= scope_bottom {
                let overlap = (sticky_y - scope_top).max(0.);
                if h > overlap {
                    slots.push(Slot {
                        candidate: c,
                        y: panel - overlap,
                        clip_top: panel,
                    });
                }
                panel += h - overlap;
                if overlap > 0. || slots.len() == MAX_LINES || panel + 2. * h > height / 2. {
                    break;
                }
            }
        }
        (slots, panel)
    }

    fn from_origin<'a>(
        active: &EditorDocument,
        viewport: Rect,
        base_x: f32,
        base_y: f32,
        coords: impl Into<Coordinates<'a>>,
        count: usize,
    ) -> Self {
        let coords = coords.into();
        let h = coords.0;
        let doc = &active.document;
        let Some(index) = doc
            .highlight_analysis()
            .map(|analysis| analysis.sticky_scopes())
            .filter(|index| !index.scopes().is_empty())
        else {
            return Self::default();
        };
        if count == 0 || !viewport.is_positive() || h <= 0. {
            return Self::default();
        }
        let top = viewport.top() - base_y;
        let first = coords.containing(top).min(count - 1);
        let last = (first + MAX_LINES + 2).min(count - 1);
        let candidates = Self::visible_scopes(active, index, first..=last)
            .into_iter()
            .filter_map(|scope| {
                let range = scope.range();
                let physical = doc.line_index(range.start);
                let row = folding::visual(active, physical);
                // Скрытый свёрткой дочерний заголовок никогда не оживает
                // на строке внешнего placeholder.
                if folding::physical(active, row) != physical {
                    return None;
                }
                let last = folding::visual(active, doc.line_index(range.end));
                Some(Candidate {
                    row,
                    last,
                    anchor: range.start,
                })
            })
            .collect();
        let (slots, height) = Self::arrange(candidates, top, viewport.height(), coords);
        Self {
            slots,
            height,
            row_height: h,
            viewport,
            base_x,
        }
    }

    /// Физические строки после проекции свёрток могут отстоять друг
    /// от друга на десятки тысяч строк. Ищем только предков начала и
    /// заголовки непосредственно на каждой из максимум восьми строк.
    fn visible_scopes(
        active: &EditorDocument,
        index: &StickyIndex,
        rows: RangeInclusive<usize>,
    ) -> Vec<StickyScope> {
        let doc = &active.document;
        let begin = doc
            .line_range(folding::physical(active, *rows.start()))
            .start;
        let mut scopes = index.ancestors_before(begin);
        for row in rows {
            let line = doc.line_range(folding::physical(active, row));
            // Все многострочные области, начинающиеся на одной физической
            // строке, вложены. В отсортированном индексе первая внешняя
            // обладает наибольшим концом; остальные всё равно дали бы
            // тот же visual header. Не копируем даже тысячи таких узлов.
            if let Some(scope) = index
                .starting_in(line.clone())
                .iter()
                .find(|scope| scope.range().end > line.end)
            {
                scopes.push(*scope);
            }
        }
        scopes.dedup();
        scopes
    }

    pub(super) fn at_rows(
        active: &EditorDocument,
        content: &Ui,
        editor: Rect,
        gutter: &Gutter,
        rows: &Range<usize>,
        coords: Coordinates<'_>,
        count: usize,
    ) -> Self {
        let origin = content.next_widget_position();
        let viewport = editor.intersect(content.clip_rect().with_min_x(gutter.rect().left()));
        Self::from_origin(
            active,
            viewport,
            origin.x,
            origin.y - coords.top(rows.start),
            coords,
            count,
        )
    }

    /// Показываем каретку в фактической видимой области при keyboard reveal,
    /// но не меняем координаты ручной прокрутки, сохранения и восстановления.
    pub(super) fn reveal_y(
        active: &EditorDocument,
        viewport: Rect,
        coords: Coordinates<'_>,
        row: usize,
        y: f32,
    ) -> f32 {
        let layout = Self::from_origin(
            active,
            viewport,
            viewport.left(),
            viewport.top() + f32::from(CONTENT_TOP) - y,
            coords,
            folding::row_count(active),
        );
        if layout.height == 0. {
            return y;
        }
        let target = f32::from(CONTENT_TOP) + coords.text_top(row);
        y.min((target - layout.height - 1.).max(0.))
    }

    pub(super) fn covered(&self) -> Option<Rect> {
        (self.height > 0.).then(|| self.viewport.with_max_y(self.viewport.top() + self.height))
    }

    pub(super) fn clip(&self, rect: Rect) -> Rect {
        self.covered().map_or(rect, |covered| {
            rect.with_min_y(rect.top().max(covered.bottom()))
        })
    }

    /// Status overlay рисуется выше этого слоя. Во время интеграции передаём
    /// его актуальный прямоугольник; не создаём под ним навигационных целей.
    pub(super) fn visible_rows(&self) -> impl Iterator<Item = usize> + Clone + '_ {
        self.slots.iter().map(|slot| slot.candidate.row)
    }

    #[allow(clippy::too_many_arguments)] // Контекст уже созданного viewport, не новые модели.
    pub(super) fn paint(
        &self,
        ui: &Ui,
        active: &EditorDocument,
        owner: Id,
        gutter: &Gutter,
        cell_width: f32,
        palette: &Palette,
        language: Localization,
        status: Option<Rect>,
        overview: bool,
        actions: &mut Vec<Action>,
    ) -> bool {
        let Some(covered) = self.covered() else {
            return false;
        };
        let scrollbar = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
        let strip = if overview {
            scrollbar.max(super::overview_stripe::MARK_WIDTH)
        } else {
            scrollbar
        };
        // Полоса находится над закреплёнными строками и рисуется после них.
        // В её зоне не регистрируем навигационные цели.
        let right = covered.right();
        let hit_right = (right - strip).max(gutter.content().left());
        let mut hovered = false;
        let painter = ui.painter().with_clip_rect(self.viewport);
        for slot in &self.slots {
            let row = Rect::from_min_max(
                pos2(self.base_x, covered.top() + slot.y),
                pos2(
                    right.max(self.base_x),
                    covered.top() + slot.y + self.row_height,
                ),
            );
            let hit = Rect::from_min_max(
                pos2(covered.left(), covered.top() + slot.clip_top),
                pos2(right, row.bottom()),
            );
            let text_hit = hit
                .with_min_x(gutter.content().left())
                .with_max_x(hit_right);
            let hit_without_status = |rect: Rect| -> [Rect; 2] {
                if let Some(status) = status.filter(|status| status.intersects(rect)) {
                    // Индикатор всегда в правом верхнем углу.
                    [
                        rect.with_max_x(rect.right().min(status.left())),
                        rect.with_min_x(rect.left().max(status.left()))
                            .with_min_y(rect.top().max(status.bottom())),
                    ]
                } else {
                    [rect, Rect::NOTHING]
                }
            };
            let mut hover = false;
            let mut clicked = false;
            for (part, rect) in hit_without_status(text_hit)
                .into_iter()
                .enumerate()
                .filter(|(_, r)| r.is_positive())
            {
                let response = ui.interact(
                    rect,
                    owner.with(("sticky-text", slot.candidate.anchor, part)),
                    Sense::click(),
                );
                hover |= response.hovered();
                clicked |= response.clicked_by(eframe::egui::PointerButton::Primary);
            }
            let gutter_hit = hit.with_max_x(gutter.content().left());
            for (part, rect) in hit_without_status(gutter_hit)
                .into_iter()
                .enumerate()
                .filter(|(_, r)| r.is_positive())
            {
                ui.interact(
                    rect,
                    owner.with(("sticky-gutter", slot.candidate.anchor, part)),
                    Sense::click(),
                );
            }
            hovered |= hover;
            let clip = painter.with_clip_rect(hit);
            clip.rect_filled(
                hit,
                0.,
                color(if hover {
                    palette.editor.current_line
                } else {
                    palette.island
                }),
            );
            let visual = folding::layout(
                &clip,
                active,
                slot.candidate.row,
                None,
                None,
                &palette.editor,
                language,
            );
            let origin = visual.origin(row, cell_width);
            let text_clip = clip.with_clip_rect(hit.with_min_x(gutter.content().left()));
            visual.decorate_inline_previews(&text_clip, row);
            visual.paint(&text_clip, origin, row, &palette.editor, None);
            super::links::paint_underlines(
                &text_clip,
                &visual,
                origin,
                &active.document,
                None,
                &palette.editor,
            );
            gutter.number_on(
                &clip,
                folding::physical(active, slot.candidate.row) + 1,
                row.center().y,
                false,
            );
            // Нативный Islands Dark скрывает вертикальную линию gutter
            // внутри панели; она продолжается под нижним разделителем.
            if clicked
                && ui.is_enabled()
                && let Some(model) = &active.editor_buffer
            {
                // Проверяем ревизию и наличие anchor снова при dispatch.
                actions.push(Action::NavigateStickyScope(
                    active.id,
                    active.epoch,
                    active.generation,
                    model.revision,
                    slot.candidate.anchor,
                ));
            }
        }
        let bottom = covered.bottom();
        let pixel = 1. / ui.pixels_per_point();
        painter.rect_filled(
            Rect::from_min_size(pos2(covered.left(), bottom), vec2(covered.width(), pixel)),
            0.,
            color(palette.editor.gutter_divider),
        );
        let height = (self.row_height * 0.25).floor();
        // Линейная альфа-тень из IDEA, без отдельной текстуры/слоя.
        let top = bottom + pixel;
        let mut mesh = eframe::egui::epaint::Mesh::default();
        let dark = Color32::from_black_alpha(32);
        for (x, y, c) in [
            (covered.left(), top, dark),
            (right, top, dark),
            (right, top + height, Color32::TRANSPARENT),
            (covered.left(), top + height, Color32::TRANSPARENT),
        ] {
            mesh.colored_vertex(pos2(x, y), c);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(eframe::egui::Shape::mesh(mesh));
        hovered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::editor::test_fixture;

    fn group(row: usize, last: usize) -> Candidate {
        Candidate {
            row,
            last,
            anchor: row,
        }
    }

    #[test]
    fn sticky_scope_waits_until_its_text_not_its_usage_lens_has_scrolled_out() {
        let g = super::super::viewport::row_geometry::Geometry::above(
            9,
            22.,
            22.,
            vec![(0, 0), (6, 1)],
        );
        let coords = Coordinates(22., Some(&g));
        assert!(
            Layout::arrange(vec![group(0, 6)], 22., 440., coords)
                .0
                .is_empty()
        );
        assert_eq!(Layout::arrange(vec![group(0, 6)], 23., 440., coords).1, 22.);
        // At this offset the end row is still on screen because its lens preceded it.
        assert_eq!(
            Layout::arrange(vec![group(0, 6)], 154., 440., coords).1,
            22.
        );
        assert_eq!(Layout::arrange(vec![group(0, 6)], 187., 440., coords).1, 0.);
    }

    #[test]
    fn reference_geometry_stack_exit_minimum_and_height_cap() {
        let groups = vec![group(0, 20), group(1, 10), group(12, 19)];
        // Заголовки ещё находятся в собственных слотах.
        assert!(Layout::arrange(groups.clone(), 0., 440., 22.).0.is_empty());
        let (slots, height) = Layout::arrange(groups.clone(), 7. * 22., 440., 22.);
        assert_eq!(height, 44.);
        assert_eq!(
            slots
                .iter()
                .map(|s| (s.candidate.row, s.y))
                .collect::<Vec<_>>(),
            [(0, 0.), (1, 22.)]
        );
        // Последняя строка вложенной группы выталкивает только её заголовок.
        let (slots, height) = Layout::arrange(groups.clone(), 8.5 * 22., 440., 22.);
        assert_eq!(height, 33.);
        assert_eq!((slots[1].y, slots[1].clip_top), (11., 22.));
        let (slots, height) = Layout::arrange(groups, 13. * 22., 440., 22.);
        assert_eq!(height, 44.);
        assert_eq!(slots[1].candidate.row, 12);
        assert!(
            Layout::arrange(vec![group(0, 3)], 22., 440., 22.)
                .0
                .is_empty()
        );
        assert!(
            Layout::arrange(vec![group(0, 99)], 88., 80., 22.)
                .0
                .is_empty()
        );
        let deep = (0..10).map(|row| group(row, 99)).collect();
        assert_eq!(Layout::arrange(deep, 440., 880., 22.).0.len(), MAX_LINES);
    }

    #[test]
    fn real_yaml_uses_nested_headers_not_scalar_or_following_root_group() {
        let source = format!(
            "messages:\n  warmup:\n{}outside: yes\n",
            (0..100)
                .map(|i| format!("    key{i}: value\n"))
                .collect::<String>()
        );
        let (_workspace, active) = test_fixture::editor(&source, "sticky.yml", true);
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(600., 440.));
        let layout = Layout::from_origin(
            &active,
            rect,
            70.,
            -88. * 22.,
            22.,
            active.document.line_count(),
        );
        assert_eq!(layout.slots.len(), 2);
        assert_eq!(
            layout
                .slots
                .iter()
                .map(|s| active
                    .document
                    .line(active.document.line_index(s.candidate.anchor)))
                .collect::<Vec<_>>(),
            ["messages:", "  warmup:"]
        );
        let end = Layout::from_origin(
            &active,
            rect,
            70.,
            -102. * 22.,
            22.,
            active.document.line_count(),
        );
        assert!(end.slots.is_empty());
    }

    #[test]
    fn large_collapsed_yaml_group_never_enters_visible_scope_query() {
        let hidden = (0..400)
            .map(|i| format!("    group{i}:\n      value: x\n"))
            .collect::<String>();
        let source = format!(
            "root:\n  hidden:\n{hidden}  visible:\n    one: x\n    two: x\n    three: x\n    four: x\n    five: x\noutside: yes\n"
        );
        let (mut workspace, mut active) = test_fixture::editor(&source, "sticky.yml", true);
        let view = active.folding.as_ref().unwrap();
        let hidden_id = view
            .index
            .regions()
            .iter()
            .position(|region| source[region.range()].starts_with("hidden:"))
            .unwrap();
        assert!(workspace.toggle_editor_fold(
            active.id,
            active.epoch,
            active.generation,
            view.revision,
            view.index.token(),
            hidden_id
        ));
        test_fixture::sync(&workspace, &mut active);
        assert!(folding::physical(&active, 2) > 800);
        let index = active
            .document
            .highlight_analysis()
            .unwrap()
            .sticky_scopes();
        assert!(index.scopes().len() > 400);
        let scopes = Layout::visible_scopes(&active, index, 1..=8);
        let headers: Vec<_> = scopes
            .iter()
            .map(|scope| {
                active
                    .document
                    .line(active.document.line_index(scope.range().start))
                    .trim()
            })
            .collect();
        assert_eq!(headers, ["root:", "hidden:", "visible:"]);
        // После свёртки сам hidden не занимает пять визуальных строк.
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(600., 440.));
        let layout = Layout::from_origin(
            &active,
            rect,
            70.,
            -3. * 22.,
            22.,
            folding::row_count(&active),
        );
        assert_eq!(
            layout
                .slots
                .iter()
                .map(|slot| active
                    .document
                    .line(active.document.line_index(slot.candidate.anchor))
                    .trim())
                .collect::<Vec<_>>(),
            ["root:", "visible:"]
        );
    }
}
