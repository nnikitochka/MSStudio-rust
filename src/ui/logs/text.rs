//! Merge already parsed visible ranges with the bounded shared Find marks.
//! No source parsing or file access: only the current changed page is shaped.
use eframe::egui::{Color32, FontFamily, FontId, Stroke, TextFormat, text::LayoutJob};
use msstudio::text_colors::{Color, Span, Style};
use std::ops::Range;

use crate::{
    theme::{Palette, metrics},
    ui::{editor::BOLD_BRACE_FONT, widgets::color},
};

fn resolve(palette: &Palette, value: Color, background: bool, bold: bool) -> Color32 {
    let [r, g, b] = match value {
        Color::Ansi(index) => palette.terminal.ansi_color(
            if bold && !background && index < 8 {
                index + 8
            } else {
                index
            },
            background,
        ),
        Color::Indexed(index) => palette.terminal.ansi_color(index, background),
        Color::Rgb(rgb) => rgb,
    };
    Color32::from_rgb(r, g, b)
}
fn readable_on(foreground: Color32, background: Color32) -> bool {
    let luminance = |color| {
        let rgb = eframe::egui::Rgba::from(color);
        0.2126 * rgb.r() + 0.7152 * rgb.g() + 0.0722 * rgb.b()
    };
    let a = luminance(foreground);
    let b = luminance(background);
    // Маленькая пиктограмма должна быть различима и на выделенной строке.
    (a.max(b) + 0.05) >= 3. * (a.min(b) + 0.05)
}

fn indicator_style(
    palette: &Palette,
    row_background: Color32,
    mut style: msstudio::projects::SeverityStyle,
) -> Option<Color32> {
    // Здесь нет фона строки из исходного логгера: reverse без заданного
    // фона не должен превращать цвет значка в цвет подложки редактора.
    if style.reverse && style.background.is_none() {
        style.reverse = false;
    }
    let candidate = |style: msstudio::projects::SeverityStyle| {
        let explicit = if style.reverse {
            style.background
        } else {
            style.foreground
        };
        explicit?;
        let tint = format_style(palette, crate::presentation::severity_style(style)).color;
        readable_on(tint, row_background).then_some(tint)
    };
    candidate(style).or_else(|| {
        // Второй буквальный цвет профиля применяем только если первый не
        // различим на данной подложке; иначе сохраняем цвет просмотрщика.
        style.reverse = !style.reverse;
        candidate(style)
    })
}

pub(super) fn severity_indicator_color(
    palette: &Palette,
    row_background: Color32,
    profile: Option<&msstudio::projects::LoggerProfile>,
    severity: msstudio::projects::Severity,
) -> Color32 {
    profile
        .and_then(|profile| profile.style(severity))
        .and_then(|style| indicator_style(palette, row_background, style))
        .or_else(|| {
            msstudio::projects::LoggerProfile::fallback()
                .style(severity)
                .and_then(|style| indicator_style(palette, row_background, style))
        })
        .unwrap_or_else(|| color(palette.primary))
}

fn format_style(palette: &Palette, style: Style) -> TextFormat {
    let mut foreground = style.foreground.map_or_else(
        || color(palette.primary),
        |v| resolve(palette, v, false, style.bold),
    );
    let mut background = style.background.map_or_else(
        || color(palette.island),
        |v| resolve(palette, v, true, style.bold),
    );
    if style.inverse {
        std::mem::swap(&mut foreground, &mut background);
    }
    if style.dim {
        let mix = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
        foreground = Color32::from_rgb(
            mix(foreground.r(), background.r()),
            mix(foreground.g(), background.g()),
            mix(foreground.b(), background.b()),
        );
    }
    TextFormat {
        font_id: if style.bold {
            FontId::new(14., FontFamily::Name(BOLD_BRACE_FONT.into()))
        } else {
            FontId::monospace(14.)
        },
        line_height: Some(metrics::EDITOR_LINE_HEIGHT),
        color: foreground,
        background: if style.background.is_some() || style.inverse {
            background
        } else {
            Color32::TRANSPARENT
        },
        expand_bg: 0.,
        italics: style.italic,
        underline: if style.underline {
            Stroke::new(1., foreground)
        } else {
            Stroke::NONE
        },
        strikethrough: if style.strikethrough {
            Stroke::new(1., foreground)
        } else {
            Stroke::NONE
        },
        ..Default::default()
    }
}

/// Both inputs consist of sorted, disjoint, real UTF-8 byte ranges.
/// Shared Find's active/background fills override a stored background only
/// where a match actually intersects; no change to copied text or other styles.
pub(in crate::ui) fn job(
    visible: &str,
    spans: &[Span],
    marks: &[Range<usize>],
    current: Option<usize>,
    palette: &Palette,
) -> LayoutJob {
    let mut job = LayoutJob {
        text: String::with_capacity(visible.len()),
        ..Default::default()
    };
    job.wrap.max_width = f32::INFINITY;
    // Preserve the currently selected match even after the visual cap.
    let mut marks = marks
        .iter()
        .enumerate()
        .filter(|(index, _)| *index < 1024 || Some(*index) == current)
        .peekable();
    let mut styles = spans.iter().peekable();
    let mut at = 0;
    while at < visible.len() {
        while styles.peek().is_some_and(|s| s.range.end <= at) {
            styles.next();
        }
        while marks.peek().is_some_and(|(_, range)| range.end <= at) {
            marks.next();
        }
        let (style, style_end) = styles
            .peek()
            .map_or((Style::default(), visible.len()), |span| {
                if span.range.start <= at {
                    (span.style, span.range.end)
                } else {
                    (Style::default(), span.range.start)
                }
            });
        let (highlight, mark_end) = marks
            .peek()
            .map_or((None, visible.len()), |(index, range)| {
                if range.start <= at {
                    (Some(Some(*index) == current), range.end)
                } else {
                    (None, range.start)
                }
            });
        let end = style_end.min(mark_end);
        debug_assert!(end > at && visible.is_char_boundary(end));
        let mut format = format_style(palette, style);
        if let Some(active) = highlight {
            format.background = color(if active {
                palette.selection
            } else {
                palette.editor.find_result
            });
        }
        job.append(&visible[at..end], 0., format);
        at = end;
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ISLAND_DARK;
    use eframe::egui::epaint::text::ByteRangeExt;
    use msstudio::text_colors::{FormatPolicy, parse};

    #[test]
    fn reversed_severity_indicator_uses_explicit_hue_not_default_background() {
        use msstudio::projects::{LoggerColor, SeverityStyle};
        let palette = &crate::theme::ISLAND_DARK;
        let background = color(palette.island);
        let style = SeverityStyle {
            foreground: Some(LoggerColor::Rgb([240, 110, 30])),
            reverse: true,
            ..SeverityStyle::default()
        };
        assert_eq!(
            indicator_style(palette, background, style),
            Some(Color32::from_rgb(240, 110, 30))
        );
        let reversed = SeverityStyle {
            background: Some(LoggerColor::Rgb([55, 180, 90])),
            ..style
        };
        assert_eq!(
            indicator_style(palette, background, reversed),
            Some(Color32::from_rgb(55, 180, 90))
        );
        assert_eq!(
            indicator_style(palette, background, SeverityStyle::default()),
            None
        );
        let black_background = SeverityStyle {
            background: Some(LoggerColor::Rgb([0, 0, 0])),
            ..style
        };
        assert_eq!(
            indicator_style(palette, background, black_background),
            Some(Color32::from_rgb(240, 110, 30))
        );
        let black_foreground = SeverityStyle {
            foreground: Some(LoggerColor::Rgb([0, 0, 0])),
            ..SeverityStyle::default()
        };
        assert_eq!(indicator_style(palette, background, black_foreground), None);
        let selected = color(palette.selection);
        for severity in [
            msstudio::projects::Severity::Warn,
            msstudio::projects::Severity::Error,
        ] {
            let tint = severity_indicator_color(palette, selected, None, severity);
            assert!(readable_on(tint, selected));
        }
    }

    #[test]
    fn layout_keeps_visible_unicode_styles_and_overlapping_find_exact() {
        let parsed = parse(
            "plain §aАБ§r end \x1b[1;31;48;5;202mC\x1b[0m",
            FormatPolicy::LOGS,
        );
        let visible = parsed.text.as_ref();
        let start = visible.find('Б').unwrap();
        let end = visible.find("end").unwrap() + 3;
        let mark = start..end;
        let job = job(
            visible,
            &parsed.spans,
            std::slice::from_ref(&mark),
            Some(0),
            &ISLAND_DARK,
        );
        assert_eq!(job.text, "plain АБ end C");
        let fmt = |byte: usize| {
            job.sections
                .iter()
                .find(|section| section.byte_range.as_usize().contains(&byte))
                .map(|section| &section.format)
                .unwrap()
        };
        let a = fmt(visible.find('А').unwrap());
        assert_eq!(a.color, Color32::from_rgb(85, 255, 85));
        assert_eq!(a.background, Color32::TRANSPARENT);
        let b = fmt(start);
        assert_eq!(b.color, a.color);
        assert_eq!(b.background, color(ISLAND_DARK.selection));
        let plain = fmt(visible.find("end").unwrap());
        assert_eq!(plain.color, color(ISLAND_DARK.primary));
        assert_eq!(plain.background, color(ISLAND_DARK.selection));
        let ansi = fmt(visible.find('C').unwrap());
        assert_eq!(ansi.color, Color32::from_rgb(255, 107, 122));
        assert_eq!(ansi.background, Color32::from_rgb(255, 95, 0));
        assert_eq!(
            ansi.font_id.family,
            FontFamily::Name(BOLD_BRACE_FONT.into())
        );
        let mut prior = 0;
        for section in &job.sections {
            let range = section.byte_range.as_usize();
            assert_eq!(range.start, prior);
            assert!(visible.is_char_boundary(range.end));
            prior = range.end;
        }
        assert_eq!(prior, visible.len());
    }

    #[test]
    fn find_keeps_current_past_cap_and_plain_single_section() {
        let source = "x ".repeat(1100);
        let ranges = (0..1100).map(|i| i * 2..i * 2 + 1).collect::<Vec<_>>();
        let highlighted = job(&source, &[], &ranges, Some(1099), &ISLAND_DARK);
        assert_eq!(highlighted.text, source);
        let current = highlighted
            .sections
            .iter()
            .find(|section| section.byte_range.as_usize().contains(&(1099 * 2)))
            .unwrap();
        assert_eq!(current.format.background, color(ISLAND_DARK.selection));
        let plain = job("текст\n", &[], &[], None, &ISLAND_DARK);
        assert_eq!(plain.sections.len(), 1);
    }
}
