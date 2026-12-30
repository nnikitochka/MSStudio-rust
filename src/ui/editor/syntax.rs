//! Отображение готового синтаксического анализа. Рендер не запускает парсеры.

use std::ops::Range;

use eframe::egui::{
    Painter, Pos2, Response, Shape, Stroke, pos2,
    text::{ByteIndex, LayoutJob, LayoutSection, TextFormat},
};
use msstudio::{
    hocon::HoconHighlightKind, json::JsonHighlightKind, properties::PropertiesHighlightKind,
    toml::TomlHighlightKind, yaml::YamlHighlightKind,
};

use crate::{
    localization::Key,
    presentation::diagnostic_error_text,
    theme::{EditorPalette, metrics},
    workspace::{
        PreviewText, SyntaxAnalysis, SyntaxDiagnostic, SyntaxDiagnosticKind, SyntaxFormat,
        TodoHighlight,
    },
};

use super::{Studio, color, typography::comment_italic_family, viewport::VisualLine};

fn yaml_text_format(kind: Option<YamlHighlightKind>, palette: &EditorPalette) -> TextFormat {
    use YamlHighlightKind::*;
    let rgb = match kind {
        Some(Key) => palette.keyword,
        Some(Quoted) => palette.string,
        Some(Number) => palette.number,
        Some(Comment) => palette.yaml_comment,
        Some(Tag | Anchor | Alias) => palette.yaml_reference,
        Some(Plain | Punctuation) | None => palette.text,
    };
    let mut format = plain_format(palette);
    format.color = color(rgb);
    if kind == Some(Comment) {
        format.font_id.family = comment_italic_family();
    }
    format
}

fn toml_text_format(kind: TomlHighlightKind, palette: &EditorPalette) -> TextFormat {
    use TomlHighlightKind::*;
    let rgb = match kind {
        Key | Escape | InvalidEscape => palette.keyword,
        String => palette.string,
        Number => palette.number,
        Comment => palette.comment,
        Boolean | Date | Punctuation => palette.text,
    };
    TextFormat {
        color: color(rgb),
        italics: kind == Date,
        // Даже если строгий валидатор остановился на более ранней ошибке,
        // видимая неверная escape-последовательность должна выделяться.
        underline: if kind == InvalidEscape {
            Stroke::new(1., color(palette.error))
        } else {
            Stroke::NONE
        },
        font_id: eframe::egui::FontId::monospace(metrics::BODY_SIZE),
        ..Default::default()
    }
}

fn properties_text_format(kind: PropertiesHighlightKind, palette: &EditorPalette) -> TextFormat {
    use PropertiesHighlightKind::*;
    let rgb = match kind {
        Key => palette.keyword,
        Value => palette.string,
        Number => palette.number,
        Comment => palette.comment,
        Separator => palette.properties_separator,
        Escape => palette.text,
        InvalidEscape => palette.properties_invalid_escape,
    };
    TextFormat {
        color: color(rgb),
        // Валидатор сообщает первую ошибку, а остальные неверные escape
        // остаются визуально различимыми без дополнительных диагностик.
        underline: if kind == InvalidEscape {
            Stroke::new(1., color(palette.error))
        } else {
            Stroke::NONE
        },
        font_id: eframe::egui::FontId::monospace(metrics::BODY_SIZE),
        ..Default::default()
    }
}

fn json_text_format(kind: JsonHighlightKind, palette: &EditorPalette) -> TextFormat {
    use JsonHighlightKind::*;
    let rgb = match kind {
        Key => palette.json_property_key,
        String => palette.string,
        Number => palette.number,
        Keyword | Escape | InvalidEscape => palette.keyword,
        Comment => palette.comment,
        Punctuation => palette.text,
    };
    TextFormat {
        color: color(rgb),
        // Лексический слой выделяет неверные escape даже за первой ошибкой.
        underline: if kind == InvalidEscape {
            Stroke::new(1., color(palette.error))
        } else {
            Stroke::NONE
        },
        font_id: eframe::egui::FontId::monospace(metrics::BODY_SIZE),
        ..Default::default()
    }
}

fn snbt_text_format(kind: msstudio::snbt::SnbtTokenKind, palette: &EditorPalette) -> TextFormat {
    use msstudio::snbt::SnbtTokenKind::*;
    let rgb = match kind {
        Key => palette.json_property_key,
        String => palette.string,
        Number => palette.number,
        Keyword => palette.keyword,
        Punctuation => palette.text,
    };
    TextFormat {
        color: color(rgb),
        ..plain_format(palette)
    }
}

fn hocon_text_format(kind: HoconHighlightKind, palette: &EditorPalette) -> TextFormat {
    use HoconHighlightKind::*;
    // Одинаковая семантика получает существующие цвета Islands Dark:
    // свойства как JSON, ссылки на значения как YAML.
    let rgb = match kind {
        Key => palette.json_property_key,
        String => palette.string,
        Number => palette.number,
        Keyword | Escape | InvalidEscape | Include => palette.keyword,
        Comment => palette.comment,
        Substitution => palette.yaml_reference,
        UnresolvedSubstitution => palette.error,
        Punctuation => palette.text,
    };
    TextFormat {
        color: color(rgb),
        underline: if kind == InvalidEscape {
            Stroke::new(1., color(palette.error))
        } else {
            Stroke::NONE
        },
        font_id: eframe::egui::FontId::monospace(metrics::BODY_SIZE),
        ..Default::default()
    }
}

fn script_text_format(
    language: msstudio::script::ScriptKind,
    kind: msstudio::script::ScriptHighlightKind,
    palette: &EditorPalette,
) -> TextFormat {
    use msstudio::script::ScriptHighlightKind::*;
    let rgb = match kind {
        Keyword | Escape => palette.keyword,
        Command if language == msstudio::script::ScriptKind::Shell => palette.script_command,
        Command => palette.keyword,
        String => palette.string,
        Number => palette.number,
        Variable => palette.text,
        Comment => palette.comment,
        Operator | Punctuation | Text => palette.text,
    };
    TextFormat {
        font_id: eframe::egui::FontId::monospace(metrics::BODY_SIZE),
        color: color(rgb),
        ..Default::default()
    }
}

fn provider_text_format(
    kind: msstudio::provider::HighlightRole,
    palette: &EditorPalette,
) -> TextFormat {
    use msstudio::provider::HighlightRole::*;
    let rgb = match kind {
        Keyword | Escape | Event => palette.keyword,
        String => palette.string,
        Number => palette.number,
        Type | Option | Function => palette.script_command,
        Comment => palette.comment,
        Variable | Operator | Punctuation | Text => palette.text,
    };
    TextFormat {
        color: color(rgb),
        ..plain_format(palette)
    }
}

fn plain_format(palette: &EditorPalette) -> TextFormat {
    TextFormat {
        font_id: eframe::egui::FontId::monospace(metrics::BODY_SIZE),
        color: color(palette.text),
        ..Default::default()
    }
}

/// Парсеры имеют собственные типы ролей, но алгоритм обрезки один.
pub(super) fn layout_fragment(
    analysis: &SyntaxAnalysis,
    source: &str,
    byte_start: usize,
    palette: &EditorPalette,
) -> LayoutJob {
    match analysis {
        SyntaxAnalysis::Yaml(analysis) => layout_spans(
            &analysis.highlights,
            source,
            byte_start,
            palette,
            |token| &token.range,
            |token| yaml_text_format(Some(token.kind), palette),
        ),
        SyntaxAnalysis::Toml(analysis) => layout_spans(
            &analysis.highlights,
            source,
            byte_start,
            palette,
            |token| &token.range,
            |token| toml_text_format(token.kind, palette),
        ),
        SyntaxAnalysis::Properties(analysis) => layout_spans(
            &analysis.highlights,
            source,
            byte_start,
            palette,
            |token| &token.range,
            |token| properties_text_format(token.kind, palette),
        ),
        SyntaxAnalysis::Json(analysis) => layout_spans(
            &analysis.highlights,
            source,
            byte_start,
            palette,
            |token| &token.range,
            |token| json_text_format(token.kind, palette),
        ),
        SyntaxAnalysis::Script(kind, analysis) => layout_spans(
            &analysis.highlights,
            source,
            byte_start,
            palette,
            |token| &token.range,
            |token| script_text_format(*kind, token.kind, palette),
        ),
        SyntaxAnalysis::Provider(_, analysis) => layout_spans(
            &analysis.syntax.highlights,
            source,
            byte_start,
            palette,
            |token| &token.range,
            |token| provider_text_format(token.kind, palette),
        ),
        SyntaxAnalysis::Snbt(analysis) => layout_spans(
            &analysis.highlights,
            source,
            byte_start,
            palette,
            |token| &token.range,
            |token| snbt_text_format(token.kind, palette),
        ),
        SyntaxAnalysis::Hocon(analysis) => layout_spans(
            &analysis.highlights,
            source,
            byte_start,
            palette,
            |token| &token.range,
            |token| {
                let mut format = hocon_text_format(token.kind, palette);
                if analysis.unused_include_at(token.range.start).is_some() {
                    format.color = color(palette.unused_element);
                }
                format
            },
        ),
    }
}

/// Диапазоны движка абсолютные, а отрисовка работает с ограниченным фрагментом
/// одной строки. Двоичный поиск пропускает токены невидимой части документа.
fn layout_spans<T>(
    highlights: &[T],
    source: &str,
    byte_start: usize,
    palette: &EditorPalette,
    range: impl Fn(&T) -> &Range<usize>,
    format: impl Fn(&T) -> TextFormat,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let byte_end = byte_start + source.len();
    let first = highlights.partition_point(|token| range(token).end <= byte_start);
    let mut cursor = 0;
    for token in &highlights[first..] {
        let span = range(token);
        if span.start >= byte_end {
            break;
        }
        let start = span.start.max(byte_start) - byte_start;
        let end = span.end.min(byte_end) - byte_start;
        // Невалидный диапазон не должен превращаться в падение рендера.
        if start < cursor
            || start >= end
            || !source.is_char_boundary(start)
            || !source.is_char_boundary(end)
        {
            continue;
        }
        if cursor < start {
            job.append(&source[cursor..start], 0., plain_format(palette));
        }
        job.append(&source[start..end], 0., format(token));
        cursor = end;
    }
    if cursor < source.len() {
        job.append(&source[cursor..], 0., plain_format(palette));
    }
    job
}

/// Накладываем разметку задач только на видимый кусок уже подготовленного
/// снимка; границы раскладки и сам текст не меняются.
pub(super) fn decorate_todos(
    mut job: LayoutJob,
    offset: usize,
    todos: &[TodoHighlight],
    palette: &EditorPalette,
) -> LayoutJob {
    let end = offset + job.text.len();
    let first = todos.partition_point(|todo| todo.range().end <= offset);
    if todos
        .get(first)
        .is_none_or(|todo| todo.range().start >= end)
    {
        return job;
    }
    let old_sections = std::mem::take(&mut job.sections);
    let mut sections = Vec::with_capacity(old_sections.len());
    let mut index = first;
    for section in old_sections {
        let start = section.byte_range.start.0;
        let section_end = section.byte_range.end.0;
        if start == section_end {
            sections.push(section);
            continue;
        }
        let mut cursor = start;
        let piece = |range: Range<usize>, task: bool| -> LayoutSection {
            let mut out = section.clone();
            if range.start != start {
                out.leading_space = 0.;
            }
            out.byte_range = ByteIndex(range.start)..ByteIndex(range.end);
            if task {
                out.format.font_id.family = comment_italic_family();
                out.format.italics = false;
                out.format.color = color(palette.todo);
            }
            out
        };
        while let Some(todo) = todos.get(index).map(TodoHighlight::range) {
            if todo.end <= offset + cursor {
                index += 1;
                continue;
            }
            if todo.start >= offset + section_end {
                break;
            }
            let left = todo.start.max(offset + cursor) - offset;
            let right = todo.end.min(offset + section_end) - offset;
            if cursor < left {
                sections.push(piece(cursor..left, false));
            }
            sections.push(piece(left..right, true));
            cursor = right;
            if todo.end <= offset + section_end {
                index += 1;
            } else {
                break;
            }
        }
        if cursor < section_end {
            sections.push(piece(cursor..section_end, false));
        }
    }
    job.sections = sections;
    job
}

pub(super) fn errors_on_line(
    document: &PreviewText,
    index: usize,
) -> impl Iterator<Item = SyntaxDiagnostic<'_>> {
    document
        .highlight_analysis()
        .into_iter()
        .flat_map(SyntaxAnalysis::display_diagnostics)
        .filter(move |diagnostic| {
            diagnostic.kind.is_error()
                && document.line_index(diagnostic.range.start) <= index
                && document.line_index(
                    diagnostic
                        .range
                        .end
                        .saturating_sub(1)
                        .max(diagnostic.range.start),
                ) >= index
        })
}

/// Обрезаем диапазон до видимой части строки, не теряя точку EOF/перевода
/// строки. Если ошибка далеко за горизонтально обрезанным фрагментом,
/// остаётся только отметка в gutter.
fn visible_error(
    diagnostic: &Range<usize>,
    line: Range<usize>,
    visible: Range<usize>,
) -> Option<Range<usize>> {
    let start = diagnostic.start.clamp(line.start, line.end);
    let end = diagnostic.end.clamp(line.start, line.end);
    if start == end {
        return (visible.start <= start && start <= visible.end)
            .then_some(start.saturating_sub(visible.start)..end.saturating_sub(visible.start));
    }
    let start = start.max(visible.start);
    let end = end.min(visible.end);
    (start < end).then(|| start - visible.start..end - visible.start)
}

impl Studio {
    pub(in crate::ui) fn syntax_error_location(
        &self,
        format: SyntaxFormat,
        kind: SyntaxDiagnosticKind,
        reason: Option<&msstudio::DiagnosticReason>,
        line: usize,
        column: usize,
    ) -> String {
        self.localization
            .text(match format {
                SyntaxFormat::Yaml => Key::YamlErrorLocation,
                SyntaxFormat::Toml => Key::TomlErrorLocation,
                SyntaxFormat::Properties => Key::PropertiesErrorLocation,
                SyntaxFormat::Json => Key::JsonErrorLocation,
                SyntaxFormat::Hocon => Key::HoconErrorLocation,
                SyntaxFormat::Snbt => Key::NbtSnbtErrorLocation,
                SyntaxFormat::Script(_) | SyntaxFormat::Provider(_) => Key::ScriptErrorLocation,
            })
            .replace("{line}", &line.to_string())
            .replace("{column}", &column.to_string())
            .replace(
                "{message}",
                diagnostic_error_text(self.localization, format, kind, reason).as_ref(),
            )
    }

    /// Mark precisely the visible source fragments or the atomic folded token
    /// containing an error, without iterating through its hidden physical rows.
    pub(super) fn folded_diagnostics(
        &self,
        painter: &Painter,
        response: &Response,
        document: &PreviewText,
        visual: &VisualLine,
        origin: Pos2,
    ) -> bool {
        let Some(format) = document.syntax_format() else {
            return false;
        };
        let visible = visual.range();
        let diagnostics = || {
            document
                .highlight_analysis()
                .into_iter()
                .flat_map(SyntaxAnalysis::display_diagnostics)
                .filter(|d| {
                    d.kind.is_error()
                        && d.range.start <= visible.end
                        && d.range.end >= visible.start
                })
        };
        let mut found = false;
        for diagnostic in diagnostics() {
            found = true;
            let start = document
                .text
                .floor_char_boundary(diagnostic.range.start.max(visible.start).min(visible.end));
            let end = document
                .text
                .ceil_char_boundary(diagnostic.range.end.min(visible.end).max(start));
            let end = if end == start {
                document
                    .text
                    .get(start..)
                    .and_then(|s| s.chars().next())
                    .map_or(start, |c| start + c.len_utf8())
                    .min(visible.end)
            } else {
                end
            };
            for rect in visual.range_rects(start..end, origin, 0.) {
                error_wave(
                    painter,
                    rect.left(),
                    rect.right(),
                    rect.bottom() - 1.,
                    color(self.palette.editor.error),
                );
            }
        }
        if found {
            response.clone().on_hover_ui(|ui| {
                ui.set_max_width(360.);
                if !document.diagnostics_current() {
                    ui.label(self.localization.text(Key::SyntaxCheckingExplanation));
                }
                for diagnostic in diagnostics() {
                    let (line, column) = document.line_column(diagnostic.range.start);
                    ui.label(self.syntax_error_location(
                        format,
                        diagnostic.kind,
                        diagnostic.reason,
                        line,
                        column,
                    ));
                }
            });
        }
        found
    }

    pub(super) fn syntax_diagnostics(
        &self,
        painter: &Painter,
        response: &Response,
        document: &PreviewText,
        index: usize,
        (visual, origin): (&VisualLine, Pos2),
    ) -> bool {
        let Some(format) = document.syntax_format() else {
            return false;
        };
        let mut errors = errors_on_line(document, index).peekable();
        if errors.peek().is_none() {
            return false;
        }
        let row = response.rect;
        let rgb = color(self.palette.editor.error);
        let visible = visual.range();
        let source = &document.text[visible.clone()];
        let y = row.bottom() - 2.;
        for diagnostic in errors {
            let Some(range) = visible_error(
                diagnostic.range,
                document.line_range(index),
                visible.clone(),
            ) else {
                continue;
            };
            let position = |byte: usize| {
                origin.x
                    + visual
                        .local_x(visible.start + source.floor_char_boundary(byte))
                        .unwrap_or(0.)
            };
            let left = position(range.start);
            let right = position(range.end).max(left + 5.);
            error_wave(painter, left, right, y, rgb);
        }
        response.clone().on_hover_ui(|ui| {
            ui.set_max_width(360.);
            if !document.diagnostics_current() {
                ui.label(self.localization.text(Key::SyntaxCheckingExplanation));
            }
            for diagnostic in errors_on_line(document, index) {
                let (line, column) = document.line_column(diagnostic.range.start);
                ui.label(self.syntax_error_location(
                    format,
                    diagnostic.kind,
                    diagnostic.reason,
                    line,
                    column,
                ));
            }
        });
        true
    }
}

/// Общая волнистая линия ошибок для предпросмотра и редактируемого текста.
pub(super) fn error_wave(
    painter: &Painter,
    left: f32,
    right: f32,
    y: f32,
    rgb: eframe::egui::Color32,
) {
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

#[cfg(test)]
mod tests {
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::text::CCursor;

    use super::*;
    use crate::theme::ISLAND_DARK;
    use msstudio::{
        toml::{TomlAnalysis, TomlHighlight},
        yaml::{YamlAnalysis, YamlHighlight},
    };

    #[test]
    fn yaml_text_attributes_match_islands_dark_scheme() {
        use YamlHighlightKind::*;
        for (role, rgb, italic) in [
            (None, 0xbcbec4, false),
            (Some(Plain), 0xbcbec4, false),
            (Some(Punctuation), 0xbcbec4, false),
            (Some(Key), 0xcf8e6d, false),
            (Some(Quoted), 0x6aab73, false),
            (Some(Number), 0x2aacb8, false),
            (Some(Comment), 0x5f826b, true),
            (Some(Anchor), 0xe8bf6a, false),
            (Some(Alias), 0xe8bf6a, false),
            (Some(Tag), 0xe8bf6a, false),
        ] {
            let format = yaml_text_format(role, &ISLAND_DARK.editor);
            assert_eq!(format.color, color(rgb), "{role:?}");
            assert!(!format.italics, "{role:?}");
            assert_eq!(
                format.font_id.family,
                if italic {
                    comment_italic_family()
                } else {
                    eframe::egui::FontFamily::Monospace
                },
                "{role:?}",
            );
        }
    }

    #[test]
    fn layout_intersects_absolute_spans_without_losing_unicode_or_gaps() {
        let contents = "ключ: \"Привет🚀\" # текст\n";
        let start = contents.find('П').unwrap();
        let end = contents.find('"').unwrap() + 1 + "Привет🚀".len();
        let token_start = start - 1;
        let mut fixture = YamlAnalysis::default();
        fixture.highlights.extend([
            YamlHighlight {
                range: 0..8,
                kind: YamlHighlightKind::Key,
            },
            YamlHighlight {
                range: token_start..end + 1,
                kind: YamlHighlightKind::Quoted,
            },
        ]);
        let analysis = SyntaxAnalysis::Yaml(fixture);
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
        let analysis = SyntaxAnalysis::Yaml(YamlAnalysis::default());
        assert_eq!(visible_error(&(0..0), 0..0, 0..0), Some(0..0));
        let context = eframe::egui::Context::default();
        context
            .run_headless_ui(Default::default(), |ui| {
                let galley =
                    ui.painter()
                        .layout_job(layout_fragment(&analysis, "", 0, &ISLAND_DARK.editor));
                assert_eq!(galley.pos_from_cursor(CCursor::new(0)).left(), 0.);
            })
            .drop_without_applying_deltas();
    }

    #[test]
    fn zero_length_eof_and_multibyte_diagnostics_are_visible_only_in_the_correct_fragment() {
        assert_eq!(visible_error(&(12..12), 4..12, 8..12), Some(4..4));
        assert_eq!(visible_error(&(12..12), 4..12, 4..8), None);
        assert_eq!(visible_error(&(6..10), 4..12, 8..12), Some(0..2));
        assert_eq!(visible_error(&(6..10), 4..12, 4..6), None);
    }

    #[test]
    fn toml_text_attributes_match_islands_dark_scheme() {
        use TomlHighlightKind::*;
        for (role, rgb, italic, underlined) in [
            (Key, 0xcf8e6d, false, false),
            (String, 0x6aab73, false, false),
            (Number, 0x2aacb8, false, false),
            (Boolean, 0xbcbec4, false, false),
            (Date, 0xbcbec4, true, false),
            (Comment, 0x7a7e85, false, false),
            (Escape, 0xcf8e6d, false, false),
            (InvalidEscape, 0xcf8e6d, false, true),
            (Punctuation, 0xbcbec4, false, false),
        ] {
            let format = toml_text_format(role, &ISLAND_DARK.editor);
            assert_eq!(format.color, color(rgb), "{role:?}");
            assert_eq!(format.italics, italic, "{role:?}");
            assert_eq!(format.underline.width > 0., underlined, "{role:?}");
            if underlined {
                assert_eq!(format.underline.color, color(ISLAND_DARK.editor.error));
            }
        }
    }

    #[test]
    fn toml_fragment_retains_emoji_escape_and_uncolored_punctuation() {
        let source = "name = \"Игрок🚀\\n\"";
        let escape = source.find('\\').unwrap();
        let start = source.find('И').unwrap();
        let mut fixture = TomlAnalysis::default();
        fixture.highlights.extend([
            TomlHighlight {
                range: 0..4,
                kind: TomlHighlightKind::Key,
            },
            TomlHighlight {
                range: start - 1..escape,
                kind: TomlHighlightKind::String,
            },
            TomlHighlight {
                range: escape..escape + 2,
                kind: TomlHighlightKind::Escape,
            },
            TomlHighlight {
                range: escape + 2..source.len(),
                kind: TomlHighlightKind::String,
            },
        ]);
        let analysis = SyntaxAnalysis::Toml(fixture);
        let job = layout_fragment(&analysis, &source[start..], start, &ISLAND_DARK.editor);
        assert_eq!(job.text, &source[start..]);
        assert_eq!(job.sections.len(), 3);
        assert_eq!(
            job.sections[0].format.color,
            color(ISLAND_DARK.editor.string)
        );
        assert_eq!(
            job.sections[1].format.color,
            color(ISLAND_DARK.editor.keyword)
        );
        assert_eq!(
            job.sections[2].format.color,
            color(ISLAND_DARK.editor.string)
        );
    }

    #[test]
    fn properties_text_attributes_match_islands_dark_and_darcula_parent() {
        use PropertiesHighlightKind::*;
        for (role, rgb) in [
            (Key, 0xcf8e6d),
            (Value, 0x6aab73),
            (Number, 0x2aacb8),
            (Comment, 0x7a7e85),
            (Separator, 0x808080),
            (Escape, 0xbcbec4),
            (InvalidEscape, 0xf75464),
        ] {
            let format = properties_text_format(role, &ISLAND_DARK.editor);
            assert_eq!(format.color, color(rgb), "{role:?}");
            assert!(!format.italics, "{role:?}");
            let invalid = role == InvalidEscape;
            assert_eq!(format.underline.width > 0., invalid, "{role:?}");
            if invalid {
                assert_eq!(format.underline.color, color(ISLAND_DARK.editor.error));
            }
        }
    }

    #[test]
    fn properties_fragment_keeps_unicode_and_highlights_escape_ranges() {
        let source = "motd=Привет🚀\\u0041";
        let document =
            PreviewText::for_path(source.into(), std::path::Path::new("server.PROPERTIES"));
        let start = source.find('П').unwrap();
        let fragment = &source[start..];
        let analysis = document.analysis().unwrap();
        let job = layout_fragment(analysis, fragment, start, &ISLAND_DARK.editor);
        assert_eq!(job.text, fragment);
        assert_eq!(job.sections.len(), 2);
        assert_eq!(
            job.sections[0].format.color,
            color(ISLAND_DARK.editor.string)
        );
        assert_eq!(job.sections[1].format.color, color(ISLAND_DARK.editor.text));
    }

    #[test]
    fn json_text_attributes_match_islands_dark_inherited_roles() {
        use JsonHighlightKind::*;
        for (role, rgb, underlined) in [
            (Key, 0xc77dbb, false),
            (String, 0x6aab73, false),
            (Number, 0x2aacb8, false),
            (Keyword, 0xcf8e6d, false),
            (Escape, 0xcf8e6d, false),
            (InvalidEscape, 0xcf8e6d, true),
            (Comment, 0x7a7e85, false),
            (Punctuation, 0xbcbec4, false),
        ] {
            let format = json_text_format(role, &ISLAND_DARK.editor);
            assert_eq!(format.color, color(rgb), "{role:?}");
            assert!(!format.italics, "{role:?}");
            assert_eq!(format.underline.width > 0., underlined, "{role:?}");
            if underlined {
                assert_eq!(format.underline.color, color(ISLAND_DARK.editor.error));
            }
        }
    }

    #[test]
    fn json_fragment_retains_utf8_and_does_not_style_json5() {
        let source = r#"{"ключ": "Привет🚀\n", "count": 42}"#;
        let document = PreviewText::for_path(source.into(), std::path::Path::new("server.JSON"));
        let start = source.find('П').unwrap();
        let end = source.find("count").unwrap() - 3;
        let fragment = &source[start..end];
        let job = layout_fragment(
            document.analysis().unwrap(),
            fragment,
            start,
            &ISLAND_DARK.editor,
        );
        assert_eq!(job.text, fragment);
        assert_eq!(
            job.sections[0].format.color,
            color(ISLAND_DARK.editor.string)
        );
        assert_eq!(
            job.sections[1].format.color,
            color(ISLAND_DARK.editor.keyword)
        );
        assert_eq!(
            job.sections[2].format.color,
            color(ISLAND_DARK.editor.string)
        );
        let json5 =
            PreviewText::for_path("{key: true,}".into(), std::path::Path::new("server.JSON5"));
        assert!(json5.analysis().is_none());
    }

    #[test]
    fn signed_numbers_and_quoted_negative_strings_use_distinct_colors() {
        let cases = [
            ("test.yml", "Cooldown: -1\nText: \"-1\"\n"),
            ("test.properties", "Cooldown=-1\nText=\"-1\"\n"),
            ("test.toml", "Cooldown = -1\nText = \"-1\"\n"),
            ("test.json", "{\"Cooldown\": -1, \"Text\": \"-1\"}"),
        ];
        for (path, source) in cases {
            let document = PreviewText::for_path(source.into(), std::path::Path::new(path));
            let job = layout_fragment(document.analysis().unwrap(), source, 0, &ISLAND_DARK.editor);
            let start = source.find("-1").unwrap();
            let quoted = source.rfind("-1").unwrap();
            let color_at = |byte: usize| {
                job.sections
                    .iter()
                    .find(|section| {
                        section.byte_range.start.0 <= byte && byte < section.byte_range.end.0
                    })
                    .map(|section| section.format.color)
            };
            assert_eq!(
                color_at(start),
                Some(color(ISLAND_DARK.editor.number)),
                "{path}: minus"
            );
            assert_eq!(
                color_at(start + 1),
                Some(color(ISLAND_DARK.editor.number)),
                "{path}: digit"
            );
            assert_eq!(
                color_at(quoted),
                Some(color(ISLAND_DARK.editor.string)),
                "{path}: quoted minus"
            );
            assert_eq!(
                color_at(quoted + 1),
                Some(color(ISLAND_DARK.editor.string)),
                "{path}: quoted digit"
            );
        }
    }

    #[test]
    fn hocon_attributes_use_consistent_islands_dark_semantic_palette() {
        use HoconHighlightKind::*;
        for (role, rgb, underlined) in [
            (Key, 0xc77dbb, false),
            (String, 0x6aab73, false),
            (Number, 0x2aacb8, false),
            (Keyword, 0xcf8e6d, false),
            (Escape, 0xcf8e6d, false),
            (InvalidEscape, 0xcf8e6d, true),
            (Include, 0xcf8e6d, false),
            (Comment, 0x7a7e85, false),
            (Substitution, 0xe8bf6a, false),
            (Punctuation, 0xbcbec4, false),
        ] {
            let format = hocon_text_format(role, &ISLAND_DARK.editor);
            assert_eq!(format.color, color(rgb), "{role:?}");
            assert!(!format.italics, "{role:?}");
            assert_eq!(format.underline.width > 0., underlined, "{role:?}");
            if underlined {
                assert_eq!(format.underline.color, color(ISLAND_DARK.editor.error));
            }
        }
    }

    #[test]
    fn unused_include_uses_islands_foreground_without_changing_content_or_comments() {
        use msstudio::hocon::resolver::{self, Load};
        let source = "include file(\"empty.conf\") # tail\nactive=1";
        let analysis = SyntaxAnalysis::Hocon(resolver::analyze(
            std::path::Path::new("root.conf"),
            source,
            |_, _| Load::Text("{}".into()),
        ));
        let job = layout_fragment(&analysis, source, 0, &ISLAND_DARK.editor);
        assert_eq!(job.text, source);
        let end = source.find(')').unwrap() + 1;
        for section in job.sections.iter().filter(|s| s.byte_range.start.0 < end) {
            if source[section.byte_range.start.0..section.byte_range.end.0]
                .trim()
                .is_empty()
            {
                continue;
            }
            assert_eq!(section.format.color, color(0x6f737a));
            assert_eq!(section.format.underline.width, 0.);
            assert_eq!(
                section.format.background,
                eframe::egui::Color32::TRANSPARENT
            );
        }
        let comment = job
            .sections
            .iter()
            .find(|s| {
                s.byte_range
                    .contains(&eframe::egui::text::ByteIndex(source.find('#').unwrap()))
            })
            .unwrap();
        assert_eq!(comment.format.color, color(ISLAND_DARK.editor.comment));
    }

    #[test]
    fn hocon_fragment_preserves_utf8_and_does_not_style_cfg() {
        let source = r#"motd = "Привет🚀\n""#;
        for ext in ["conf", "HOCON"] {
            let path = format!("server.{ext}");
            let document = PreviewText::for_path(source.into(), std::path::Path::new(&path));
            let analysis = document.analysis().unwrap();
            assert_eq!(analysis.format(), SyntaxFormat::Hocon);
            let start = source.find('П').unwrap();
            let fragment = &source[start..];
            let job = layout_fragment(analysis, fragment, start, &ISLAND_DARK.editor);
            assert_eq!(job.text, fragment);
            assert_eq!(
                job.sections[0].format.color,
                color(ISLAND_DARK.editor.string)
            );
            assert_eq!(
                job.sections[1].format.color,
                color(ISLAND_DARK.editor.keyword)
            );
            assert_eq!(
                job.sections[2].format.color,
                color(ISLAND_DARK.editor.string)
            );
        }
        let cfg = PreviewText::for_path(
            "[other]\nkey = 1".into(),
            std::path::Path::new("server.CFG"),
        );
        assert!(cfg.analysis().is_none());
    }
}
