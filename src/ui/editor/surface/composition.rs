//! Видимая IME-композиция не принадлежит документу, истории или анализу.
//! Формируем лишь ограниченную временную строку с исходным оформлением.

use std::ops::Range;

use eframe::egui::{
    Event, FontId, Id, ImeEvent, Pos2, Rect, Stroke, Ui, pos2,
    text::{CCursor, LayoutJob, TextFormat},
    vec2,
};
use msstudio::editor_engine::Selection;

use crate::{
    theme::{EditorPalette, metrics},
    workspace::PreviewText,
};

use super::super::{caret, color, document_layout};

const MAX_VISIBLE_BYTES: usize = 2048;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Preview {
    pub(super) text: String,
    pub(super) active: Option<Range<usize>>,
}

#[derive(Clone, Copy)]
pub(super) struct Row {
    pub index: usize,
    pub rect: Rect,
    pub origin: Pos2,
}

pub(super) struct Target<'a> {
    pub document: &'a PreviewText,
    pub selection: Selection,
    pub row: Option<Row>,
    pub caret: Rect,
    pub clip: Rect,
    pub owner: Id,
    pub restart: bool,
}

impl Preview {
    pub fn update(&mut self, text: &str, active: Option<Range<usize>>) {
        if text.is_empty() {
            self.clear();
            return;
        }
        let limit = text.floor_char_boundary(MAX_VISIBLE_BYTES.min(text.len()));
        let raw = &text[..limit];
        self.text.clear();
        // Индексы платформы заданы Unicode scalar. Сохраняем их смысл
        // даже при схлопывании CRLF в один видимый перевод строки.
        let raw_columns = raw.chars().count();
        let active = active.filter(|range| range.start <= range.end && range.start <= raw_columns);
        let mut normalized = 0;
        let mut start = None;
        let mut end = None;
        let mut previous_cr = false;
        for (index, ch) in raw.chars().enumerate() {
            if let Some(range) = &active {
                if index == range.start {
                    start = Some(normalized);
                }
                if index == range.end {
                    end = Some(normalized);
                }
            }
            if ch != '\n' || !previous_cr {
                self.text.push(if ch == '\r' { '\n' } else { ch });
                normalized += 1;
            }
            previous_cr = ch == '\r';
        }
        self.active = active.map(|_| start.unwrap_or(normalized)..end.unwrap_or(normalized));
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.active = None;
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn single_row(
        &self,
        document: &PreviewText,
        range: Range<usize>,
        index: usize,
        palette: &EditorPalette,
    ) -> Option<(LayoutJob, usize)> {
        let line = document.line_range(index);
        if !(line.start <= range.start && range.end <= line.end) {
            return None;
        }
        let prefix = document.text.get(line.start..range.start)?;
        let suffix = document.text.get(range.end..line.end)?;
        let mut job = LayoutJob::simple_singleline(
            String::new(),
            FontId::monospace(metrics::BODY_SIZE),
            color(palette.text),
        );
        job.sections.clear();
        append_fragment(
            &mut job,
            document_layout(document, prefix, line.start, palette, false),
        );
        let start = prefix.chars().count();
        job.append(
            &self.text,
            0.,
            TextFormat {
                font_id: FontId::monospace(metrics::BODY_SIZE),
                color: color(palette.text),
                ..Default::default()
            },
        );
        append_fragment(
            &mut job,
            document_layout(document, suffix, range.end, palette, false),
        );
        Some((job, start))
    }

    pub fn paint(&self, ui: &Ui, target: Target<'_>, palette: &EditorPalette) -> Rect {
        if let Some((line, _)) = self.text.split_once('\n') {
            // Редкий смешанный пакет ещё не построил новую проекцию
            // кадра; до следующего repaint показываем лишь первую строку.
            if line.is_empty() {
                return target.caret;
            }
            let mut first = Self::default();
            first.update(line, self.active.clone());
            return first.paint(ui, target, palette);
        }
        let painter = ui.painter_at(target.clip);
        let typography = super::super::typography::Typography::from_context(ui.ctx());
        let row_layout = target.row.and_then(|row| {
            self.single_row(
                target.document,
                target.selection.range(),
                row.index,
                palette,
            )
            .map(|(job, start)| (row, job, start))
        });
        let (galley, origin, top, start) = if let Some((row, job, start)) = row_layout {
            let galley = painter.layout_job(typography.scale_job(job));
            let origin = pos2(row.origin.x, row.rect.center().y - galley.size().y * 0.5);
            painter.rect_filled(
                row.rect.intersect(target.clip),
                0.,
                color(palette.current_line),
            );
            (galley, origin, row.rect.top(), start)
        } else {
            // Многострочная композиция/выделение: показываем ограниченный
            // предварительный текст у каретки, без перестройки индекса строк.
            if !target.clip.intersects(target.caret) {
                return target.caret;
            }
            let galley = painter.layout_no_wrap(
                self.text.clone(),
                FontId::monospace(typography.font_size()),
                color(palette.text),
            );
            let origin = pos2(
                target.caret.left(),
                target.caret.center().y - galley.size().y * 0.5,
            );
            painter.rect_filled(
                Rect::from_min_size(origin, galley.size()),
                0.,
                color(palette.current_line),
            );
            (galley, origin, target.caret.top(), 0)
        };
        let columns = self.text.chars().count();
        let x =
            |index: usize| origin.x + galley.pos_from_cursor(CCursor::new(start + index)).left();
        let y = origin.y + galley.size().y;
        painter.galley(origin, galley.clone(), color(palette.text));
        let underline = |range: Range<usize>, stroke: Stroke| {
            if !range.is_empty() {
                painter.line_segment([pos2(x(range.start), y), pos2(x(range.end), y)], stroke);
            }
        };
        let visual = &ui.visuals().ime_composition;
        if let Some(active) = self.active.as_ref().filter(|range| !range.is_empty()) {
            underline(0..active.start, visual.inactive_underline_stroke);
            underline(active.clone(), visual.active_underline_stroke);
            underline(active.end..columns, visual.inactive_underline_stroke);
        } else {
            underline(0..columns, visual.inactive_underline_stroke);
        }
        let at = self.active.as_ref().map_or(columns, |range| range.end);
        let rect = Rect::from_min_size(
            pos2(x(at), top),
            vec2(metrics::EDITOR_CARET_WIDTH, typography.line_height()),
        );
        if self.active.as_ref().is_some_and(Range::is_empty) {
            caret::paint_virtual(
                ui,
                target.owner.with("ime"),
                at,
                (rect, origin.x),
                target.clip,
                target.restart,
                color(palette.caret),
            );
        }
        rect
    }
}

pub(super) fn append_fragment(job: &mut LayoutJob, fragment: LayoutJob) {
    let offset = job.text.len();
    job.text.push_str(&fragment.text);
    job.sections
        .extend(fragment.sections.into_iter().map(|mut section| {
            section.byte_range = section.byte_range.start + offset..section.byte_range.end + offset;
            section
        }));
}

/// Удаление surrounding использует один исходный диапазон. Не смешиваем
/// его с клавишами, вставкой или clipboard; разрешён только следующий
/// настоящий Commit той же композиции (а не произвольный Insert).
pub(super) fn surrounding_packet(events: &[Event]) -> bool {
    let (mut deletion, mut commit) = (false, false);
    for event in events {
        match event {
            Event::Ime(ImeEvent::DeleteSurrounding { .. }) if !deletion && !commit => {
                deletion = true
            }
            Event::Ime(ImeEvent::Commit(_)) if deletion && !commit => commit = true,
            Event::Ime(ImeEvent::Preedit { .. }) if !commit => {}
            Event::PointerMoved(_)
            | Event::ModifiersChanged(_)
            | Event::WindowFocused(true)
            | Event::Key { pressed: false, .. } => {}
            _ => return false,
        }
    }
    deletion
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ISLAND_DARK;
    use crate::ui::test_support::HeadlessContextExt;
    use std::path::Path;

    #[test]
    fn active_underline_and_internal_caret_are_real_shaped_positions() {
        use eframe::egui::{Color32, Context, RawInput, Shape};
        let ctx = Context::default();
        let doc = PreviewText::for_path("prefix old suffix".into(), Path::new("x.txt"));
        let selected = Selection {
            anchor: 7,
            head: 10,
        };
        let mut preview = Preview::default();
        preview.update("Ж🐈字", Some(1..2));
        let rect = Rect::from_min_size(pos2(40., 70.), vec2(350., 22.));
        let clip = rect.expand2(vec2(8., 50.));
        let inactive = Stroke::new(1., Color32::RED);
        let active = Stroke::new(3., Color32::GREEN);
        let mut cursor_x = None;
        let frame = |preview: &Preview, cursor_x: &mut Option<f32>| {
            ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 400.))),
                    ..Default::default()
                },
                |ui| {
                    ui.style_mut()
                        .visuals
                        .ime_composition
                        .inactive_underline_stroke = inactive;
                    ui.style_mut()
                        .visuals
                        .ime_composition
                        .active_underline_stroke = active;
                    let caret = preview.paint(
                        ui,
                        Target {
                            document: &doc,
                            selection: selected,
                            row: Some(Row {
                                index: 0,
                                rect,
                                origin: rect.min,
                            }),
                            caret: rect,
                            clip,
                            owner: Id::unique("ime-preview-test"),
                            restart: true,
                        },
                        &ISLAND_DARK.editor,
                    );
                    *cursor_x = Some(caret.left());
                },
            )
        };
        let output = frame(&preview, &mut cursor_x);
        let lines = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::LineSegment { points, stroke } => Some((points, *stroke)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let active_line = lines
            .iter()
            .find(|(_, stroke)| *stroke == active)
            .unwrap()
            .0;
        assert_eq!(
            lines
                .iter()
                .filter(|(_, stroke)| *stroke == inactive)
                .count(),
            2
        );
        let expected_inner_x = active_line[0].x;
        assert_eq!(cursor_x, Some(active_line[1].x));
        assert!(output.shapes.iter().any(|shape|matches!(&shape.shape,Shape::Text(text) if text.galley.text()=="prefix Ж🐈字 suffix")));
        output.drop_without_applying_deltas();

        preview.update("Ж🐈字", Some(1..1));
        let output = frame(&preview, &mut cursor_x);
        assert_eq!(cursor_x, Some(expected_inner_x));
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| matches!(&shape.shape, Shape::Path(_)))
        );
        output.drop_without_applying_deltas();
    }

    #[test]
    fn preedit_range_is_bounded_in_scalars_and_single_row_replaces_only_the_selection() {
        let mut preview = Preview::default();
        preview.update("Ж🐈字", Some(1..9));
        assert_eq!(preview.text, "Ж🐈字");
        assert_eq!(preview.active, Some(1..3));
        let doc = PreviewText::for_path("key: old, tail".into(), Path::new("x.txt"));
        let (job, start) = preview
            .single_row(&doc, 5..8, 0, &ISLAND_DARK.editor)
            .unwrap();
        assert_eq!(job.text, "key: Ж🐈字, tail");
        assert_eq!(start, 5);
        assert_eq!(&*doc.text, "key: old, tail");
        assert_eq!(job.sections.first().unwrap().byte_range.start.0, 0);
        assert_eq!(
            job.sections.last().unwrap().byte_range.end.0,
            job.text.len()
        );
        assert!(
            job.sections
                .windows(2)
                .all(|pair| pair[0].byte_range.end == pair[1].byte_range.start)
        );

        preview.update("Ж\r\n🐈\r字", Some(3..5));
        assert_eq!(preview.text, "Ж\n🐈\n字");
        assert_eq!(preview.active, Some(2..4));
        preview.update(&"Ж".repeat(4096), Some(1023..2048));
        assert_eq!(preview.text.len(), MAX_VISIBLE_BYTES);
        assert_eq!(preview.active, Some(1023..1024));
        preview.update("short", Some(12..12));
        assert!(preview.active.is_none());
        preview.update("short", Some(4..4));
        assert_eq!(preview.active, Some(4..4));
        preview.clear();
        assert!(preview.active.is_none() && preview.is_empty());
    }
}
