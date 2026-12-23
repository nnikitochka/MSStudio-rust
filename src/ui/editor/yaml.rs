//! Отображение готового анализа YAML. У рендера нет доступа к парсерам и диску.

use std::ops::Range;

use eframe::egui::{
    Galley, Painter, Response, Shape, Stroke, pos2,
    text::{CCursor, LayoutJob, TextFormat},
    vec2,
};
use msstudio::yaml::{YamlAnalysis, YamlDiagnostic, YamlDiagnosticKind, YamlHighlightKind};

use crate::{
    localization::Key,
    theme::{EditorPalette, metrics},
    workspace::PreviewText,
};

use super::{PREVIEW_TEXT_INSET, Studio, color};

fn text_format(kind: Option<YamlHighlightKind>, palette: &EditorPalette) -> TextFormat {
    use YamlHighlightKind::*;
    let rgb = match kind {
        Some(Key) => palette.keyword,
        Some(Quoted) => palette.string,
        Some(Comment) => palette.yaml_comment,
        Some(Tag | Anchor | Alias) => palette.yaml_reference,
        Some(Plain | Punctuation) | None => palette.text,
    };
    TextFormat {
        font_id: eframe::egui::FontId::monospace(metrics::BODY_SIZE),
        color: color(rgb),
        italics: kind == Some(Comment),
        ..Default::default()
    }
}

/// Диапазоны движка абсолютные, а отрисовка работает с ограниченным фрагментом
/// одной строки. Двоичный поиск пропускает токены невидимой части документа.
pub(super) fn layout_fragment(
    analysis: &YamlAnalysis,
    source: &str,
    byte_start: usize,
    palette: &EditorPalette,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let byte_end = byte_start + source.len();
    let first = analysis
        .highlights
        .partition_point(|token| token.range.end <= byte_start);
    let mut cursor = 0;
    for token in &analysis.highlights[first..] {
        if token.range.start >= byte_end {
            break;
        }
        let start = token.range.start.max(byte_start) - byte_start;
        let end = token.range.end.min(byte_end) - byte_start;
        // Невалидный диапазон не должен превращаться в падение рендера.
        if start < cursor
            || start >= end
            || !source.is_char_boundary(start)
            || !source.is_char_boundary(end)
        {
            continue;
        }
        if cursor < start {
            job.append(&source[cursor..start], 0., text_format(None, palette));
        }
        job.append(
            &source[start..end],
            0.,
            text_format(Some(token.kind), palette),
        );
        cursor = end;
    }
    if cursor < source.len() {
        job.append(&source[cursor..], 0., text_format(None, palette));
    }
    job
}

fn errors_on_line(document: &PreviewText, index: usize) -> impl Iterator<Item = &YamlDiagnostic> {
    document
        .yaml()
        .into_iter()
        .flat_map(|analysis| &analysis.diagnostics)
        .filter(move |diagnostic| {
            matches!(
                diagnostic.kind,
                YamlDiagnosticKind::Syntax
                    | YamlDiagnosticKind::DuplicateKey
                    | YamlDiagnosticKind::UnknownAlias
            ) && document.line_index(diagnostic.range.start) <= index
                && document.line_index(
                    diagnostic
                        .range
                        .end
                        .saturating_sub(1)
                        .max(diagnostic.range.start),
                ) >= index
        })
}

fn error_key(kind: YamlDiagnosticKind) -> Key {
    match kind {
        YamlDiagnosticKind::Syntax => Key::YamlSyntaxError,
        YamlDiagnosticKind::DuplicateKey => Key::YamlKeyRepeated,
        YamlDiagnosticKind::UnknownAlias => Key::YamlUnknownAlias,
        YamlDiagnosticKind::ResourceLimit => Key::YamlResourceLimit,
        YamlDiagnosticKind::Unavailable => Key::YamlUnavailable,
    }
}

/// Обрезаем диапазон до видимой части строки, не теряя точку EOF/перевода
/// строки. Если ошибка далеко за горизонтально обрезанным фрагментом,
/// остаётся только отметка в gutter.
fn visible_error(
    diagnostic: &YamlDiagnostic,
    line: Range<usize>,
    visible: Range<usize>,
) -> Option<Range<usize>> {
    let start = diagnostic.range.start.clamp(line.start, line.end);
    let end = diagnostic.range.end.clamp(line.start, line.end);
    if start == end {
        return (visible.start <= start && start <= visible.end)
            .then_some(start.saturating_sub(visible.start)..end.saturating_sub(visible.start));
    }
    let start = start.max(visible.start);
    let end = end.min(visible.end);
    (start < end).then(|| start - visible.start..end - visible.start)
}

impl Studio {
    pub(in crate::ui) fn yaml_error_location(
        &self,
        kind: YamlDiagnosticKind,
        line: usize,
        column: usize,
    ) -> String {
        self.localization
            .text(Key::YamlErrorLocation)
            .replace("{line}", &line.to_string())
            .replace("{column}", &column.to_string())
            .replace("{message}", self.localization.text(error_key(kind)))
    }

    pub(super) fn yaml_diagnostics(
        &self,
        painter: &Painter,
        response: &Response,
        document: &PreviewText,
        index: usize,
        visible: Range<usize>,
        galley: &Galley,
    ) {
        let mut errors = errors_on_line(document, index).peekable();
        if errors.peek().is_none() {
            return;
        }
        let row = response.rect;
        let rgb = color(self.palette.editor.error);
        painter.circle_filled(row.left_center() + vec2(11., 0.), 3., rgb);
        let origin = row.left_center() + vec2(PREVIEW_TEXT_INSET, -galley.size().y * 0.5);
        let source = &document.text[visible.clone()];
        let y = row.bottom() - 2.;
        for diagnostic in errors {
            let Some(range) =
                visible_error(diagnostic, document.line_range(index), visible.clone())
            else {
                continue;
            };
            let position = |byte: usize| {
                let column = source[..source.floor_char_boundary(byte)].chars().count();
                origin.x + galley.pos_from_cursor(CCursor::new(column)).left()
            };
            let left = position(range.start);
            let right = position(range.end).max(left + 5.);
            let clip = painter.clip_rect();
            // Ограничиваем число сегментов непосредственно видимой шириной.
            let (left, right) = (left.max(clip.left()), right.min(clip.right()));
            if left < right {
                let mut points = vec![pos2(left, y)];
                let mut x = left + 2.;
                let mut high = true;
                while x < right {
                    points.push(pos2(x, y + if high { -1. } else { 1. }));
                    high = !high;
                    x += 2.;
                }
                points.push(pos2(right, y));
                painter.add(Shape::line(points, Stroke::new(1., rgb)));
            }
        }
        response.clone().on_hover_ui(|ui| {
            ui.set_max_width(360.);
            for diagnostic in errors_on_line(document, index) {
                let (line, column) = document.line_column(diagnostic.range.start);
                ui.label(self.yaml_error_location(diagnostic.kind, line, column));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ISLAND_DARK;
    use msstudio::yaml::YamlHighlight;

    #[test]
    fn yaml_text_attributes_match_islands_dark_scheme() {
        use YamlHighlightKind::*;
        for (role, rgb, italic) in [
            (None, 0xbcbec4, false),
            (Some(Plain), 0xbcbec4, false),
            (Some(Punctuation), 0xbcbec4, false),
            (Some(Key), 0xcf8e6d, false),
            (Some(Quoted), 0x6aab73, false),
            (Some(Comment), 0x5f826b, true),
            (Some(Anchor), 0xe8bf6a, false),
            (Some(Alias), 0xe8bf6a, false),
            (Some(Tag), 0xe8bf6a, false),
        ] {
            let format = text_format(role, &ISLAND_DARK.editor);
            assert_eq!(format.color, color(rgb), "{role:?}");
            assert_eq!(format.italics, italic, "{role:?}");
        }
    }

    #[test]
    fn layout_intersects_absolute_spans_without_losing_unicode_or_gaps() {
        let contents = "ключ: \"Привет🚀\" # текст\n";
        let start = contents.find('П').unwrap();
        let end = contents.find('"').unwrap() + 1 + "Привет🚀".len();
        let token_start = start - 1;
        let analysis = YamlAnalysis {
            highlights: vec![
                YamlHighlight {
                    range: 0..8,
                    kind: YamlHighlightKind::Key,
                },
                YamlHighlight {
                    range: token_start..end + 1,
                    kind: YamlHighlightKind::Quoted,
                },
            ],
            diagnostics: vec![],
        };
        let source = &contents[start..end + 2];
        let job = layout_fragment(&analysis, source, start, &ISLAND_DARK.editor);
        assert_eq!(job.text, source);
        assert_eq!(job.sections.len(), 2);
        assert_eq!(
            job.sections[0].format.color,
            color(ISLAND_DARK.editor.string)
        );
        assert_eq!(job.sections[1].format.color, color(ISLAND_DARK.editor.text));
    }

    #[test]
    fn empty_line_layout_supports_a_point_error_at_eof() {
        let diagnostic = YamlDiagnostic {
            range: 0..0,
            kind: YamlDiagnosticKind::Syntax,
        };
        let analysis = YamlAnalysis {
            highlights: vec![],
            diagnostics: vec![diagnostic.clone()],
        };
        assert_eq!(visible_error(&diagnostic, 0..0, 0..0), Some(0..0));
        let context = eframe::egui::Context::default();
        context
            .run_ui(Default::default(), |ui| {
                let galley =
                    ui.painter()
                        .layout_job(layout_fragment(&analysis, "", 0, &ISLAND_DARK.editor));
                assert_eq!(galley.pos_from_cursor(CCursor::new(0)).left(), 0.);
            })
            .drop_without_applying_deltas();
    }

    #[test]
    fn zero_length_eof_and_multibyte_diagnostics_are_visible_only_in_the_correct_fragment() {
        let diagnostic = YamlDiagnostic {
            range: 12..12,
            kind: YamlDiagnosticKind::Syntax,
        };
        assert_eq!(visible_error(&diagnostic, 4..12, 8..12), Some(4..4));
        assert_eq!(visible_error(&diagnostic, 4..12, 4..8), None);
        let diagnostic = YamlDiagnostic {
            range: 6..10,
            kind: YamlDiagnosticKind::Syntax,
        };
        assert_eq!(visible_error(&diagnostic, 4..12, 8..12), Some(0..2));
        assert_eq!(visible_error(&diagnostic, 4..12, 4..6), None);
    }
}
