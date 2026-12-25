//! Immutable, already projected read-only log page. Only the worker builds it.
use msstudio::{
    projects::{LogPage, LoggerColor, LoggerProfile, SeverityStyle},
    text_colors::{Color, FormatPolicy, MAX_SPANS, Span, Style, parse},
};
use std::{borrow::Cow, ops::Range, sync::Arc};

#[derive(Clone, Debug)]
pub(crate) struct DisplayLogPage {
    /// Offsets and totals are always from the original stored document, not
    /// the potentially shorter display projection.
    pub offset: u64,
    pub next: Option<u64>,
    pub total: u64,
    pub visible: Arc<str>,
    pub styles: Option<Arc<[Span]>>,
    pub lossy: bool,
    pub limited: bool,
    pub profile: Arc<LoggerProfile>,
}

impl DisplayLogPage {
    pub fn new(page: LogPage, profile: Arc<LoggerProfile>) -> Self {
        let parsed = parse(&page.text, FormatPolicy::LOGS);
        let visible = match parsed.text {
            Cow::Borrowed(_) => page.text.clone(),
            Cow::Owned(text) => Arc::from(text),
        };
        // If parser coverage was limited, don't infer colors in the unknown
        // omitted part. A source-recorded style (even an intentional reset
        // to default) always wins over a palette inferred from the header.
        let (styles, severity_limited) = if parsed.limited {
            (parsed.spans, false)
        } else {
            compose(parsed.spans, profile.paint_ranges(&visible))
        };
        Self {
            offset: page.offset,
            next: page.next,
            total: page.total,
            visible,
            styles: (!styles.is_empty()).then(|| Arc::from(styles)),
            lossy: page.lossy,
            limited: parsed.limited || severity_limited,
            profile,
        }
    }
}

fn severity_style(style: SeverityStyle) -> Style {
    let color = |value| match value {
        LoggerColor::Ansi(index) => Color::Ansi(index),
        LoggerColor::Rgb(rgb) => Color::Rgb(rgb),
    };
    Style {
        foreground: style.foreground.map(color),
        background: style.background.map(color),
        bold: style.bold,
        dim: style.dim,
        underline: style.underline,
        inverse: style.reverse,
        ..Style::default()
    }
}

/// Keep every recorded span. Clip inferred ranges around them, using only
/// the remaining bounded range budget. Both sources are disjoint and sorted.
fn compose(
    explicit: Vec<Span>,
    severity: impl Iterator<Item = (Range<usize>, SeverityStyle)>,
) -> (Vec<Span>, bool) {
    let mut inferred: Vec<Span> = Vec::new();
    let budget = MAX_SPANS.saturating_sub(explicit.len());
    let mut limited = false;
    let mut index = 0;
    'ranges: for (range, style) in severity {
        let style = severity_style(style);
        let mut at = range.start;
        while at < range.end {
            while explicit.get(index).is_some_and(|span| span.range.end <= at) {
                index += 1;
            }
            if let Some(span) = explicit.get(index)
                && span.range.start <= at
            {
                at = span.range.end.min(range.end);
                continue;
            }
            let end = explicit
                .get(index)
                .map_or(range.end, |span| span.range.start.min(range.end));
            if let Some(last) = inferred.last_mut()
                && last.style == style
                && last.range.end == at
            {
                last.range.end = end;
            } else if inferred.len() < budget {
                inferred.push(Span {
                    range: at..end,
                    style,
                });
            } else {
                limited = true;
                break 'ranges;
            }
            at = end;
        }
    }
    if explicit.is_empty() {
        return (inferred, limited);
    }
    if inferred.is_empty() {
        return (explicit, limited);
    }
    let mut all = Vec::with_capacity(explicit.len() + inferred.len());
    let mut explicit = explicit.into_iter().peekable();
    let mut inferred = inferred.into_iter().peekable();
    while let (Some(a), Some(b)) = (explicit.peek(), inferred.peek()) {
        if a.range.start < b.range.start {
            all.push(explicit.next().unwrap());
        } else {
            all.push(inferred.next().unwrap());
        }
    }
    all.extend(explicit);
    all.extend(inferred);
    (all, limited)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(offset: u64, text: Arc<str>) -> LogPage {
        LogPage {
            offset,
            next: Some(offset + 100),
            total: offset + 200,
            text,
            lossy: false,
        }
    }

    #[test]
    fn one_worker_projection_preserves_raw_offsets_and_plain_arc_identity() {
        let raw: Arc<str> = "raw \tтекст\n".into();
        let data = DisplayLogPage::new(page(100, raw.clone()), Arc::new(LoggerProfile::fallback()));
        assert!(Arc::ptr_eq(&data.visible, &raw));
        assert!(data.styles.is_none());
        let raw: Arc<str> = "&aA§rБ\x1b[31mC\x1b[0m\n".into();
        let data = DisplayLogPage::new(page(500, raw.clone()), Arc::new(LoggerProfile::fallback()));
        assert_eq!(&*data.visible, "AБC\n");
        assert_eq!(&*raw, "&aA§rБ\x1b[31mC\x1b[0m\n");
        assert_eq!((data.offset, data.next, data.total), (500, Some(600), 700));
        let spans = data.styles.as_deref().unwrap();
        assert_eq!(spans[0].range, 0..1);
        assert_eq!(spans[0].style.foreground, Some(Color::Rgb([85, 255, 85])));
        assert_eq!(spans[1].range, 1..3);
        assert_eq!(spans[1].style, Style::default());
        assert!(!data.limited);
    }

    #[test]
    fn recorded_rgb_reset_and_decorations_override_inferred_level_or_line() {
        let parsed = parse("head &aA&rБ<bold>C</bold>D\nplain", FormatPolicy::LOGS);
        let visible = parsed.text.as_ref();
        let first = visible.find('A').unwrap();
        let reset = visible.find('Б').unwrap();
        let bold = visible.find('C').unwrap();
        let default = visible.find('D').unwrap();
        let newline = visible.find('\n').unwrap();
        let warn = SeverityStyle {
            foreground: Some(LoggerColor::Ansi(3)),
            bold: true,
            ..Default::default()
        };
        let (ranges, limited) = compose(
            parsed.spans,
            [(0..newline, warn), (newline + 1..visible.len(), warn)].into_iter(),
        );
        assert!(!limited);
        let style = |byte: usize| {
            ranges
                .iter()
                .find(|r| r.range.contains(&byte))
                .unwrap()
                .style
        };
        assert_eq!(style(0).foreground, Some(Color::Ansi(3)));
        assert_eq!(style(first).foreground, Some(Color::Rgb([85, 255, 85])));
        assert!(!style(first).bold);
        assert_eq!(style(reset), Style::default());
        assert!(style(bold).bold && style(bold).foreground.is_none());
        assert_eq!(style(default), Style::default());
        assert_eq!(style(newline + 1).foreground, Some(Color::Ansi(3)));
        assert!(
            ranges
                .windows(2)
                .all(|pair| pair[0].range.end <= pair[1].range.start)
        );
    }

    #[test]
    fn each_log_record_infers_its_level_after_unclosed_previous_color() {
        let raw: Arc<str> = concat!(
            "[12:00:00] [Server thread/INFO]: Using §btranslated by §6MenaR\r\n",
            "[12:00:01] [Server thread/INFO]: ordinary ERROR words\n",
            "[12:00:02] [Server thread/WARN]: actual warn &aexplicit &rneutral\n",
            "[12:00:03] [Server thread/ERROR]: actual error <red>tail\n",
            "[12:00:04] [Server thread/INFO]: ordinary text\n",
            "[12:00:05] [Server thread/DEBUG]: \x1b[33mcolored\n",
            "[12:00:06] [Server thread/ERROR]: actual error again\n",
            "ordinary raw ERROR message\n"
        )
        .into();
        let data = DisplayLogPage::new(page(77, raw.clone()), Arc::new(LoggerProfile::fallback()));
        assert_eq!((data.offset, data.next, data.total), (77, Some(177), 277));
        assert!(
            data.visible
                .contains("Using translated by MenaR\r\n[12:00:01]")
        );
        let spans = data.styles.as_deref().unwrap();
        let style = |byte: usize| {
            spans
                .iter()
                .find(|span| span.range.contains(&byte))
                .map(|span| span.style)
        };
        let at = |marker: &str| data.visible.find(marker).unwrap();
        assert_eq!(
            style(at("MenaR")).unwrap().foreground,
            Some(Color::Rgb([255, 170, 0]))
        );
        assert_eq!(style(at("ordinary ERROR")), None);
        let warn = at("/WARN") + 1;
        assert_eq!(style(warn).unwrap().foreground, Some(Color::Ansi(11)));
        let error = at("/ERROR") + 1;
        assert_eq!(style(error).unwrap().foreground, Some(Color::Ansi(9)));
        assert_eq!(
            style(at("explicit")).unwrap().foreground,
            Some(Color::Rgb([85, 255, 85]))
        );
        assert_eq!(style(at("neutral")), Some(Style::default()));
        assert_eq!(style(at("ordinary text")), None);
        let last_error = data.visible.rfind("/ERROR").unwrap() + 1;
        assert_eq!(style(last_error).unwrap().foreground, Some(Color::Ansi(9)));
        assert!(style(last_error).unwrap().bold);
        assert_eq!(style(at("ordinary raw ERROR")), None);
        assert!(!data.limited);
    }

    #[test]
    fn fallback_only_anchored_header_and_range_budget_preserve_recorded() {
        let raw: Arc<str> =
            "[12:34:56] [Server thread/WARN]: This ERROR is a word\nplain WARN not header".into();
        let data = DisplayLogPage::new(page(0, raw.clone()), Arc::new(LoggerProfile::fallback()));
        assert!(Arc::ptr_eq(&data.visible, &raw));
        let spans = data.styles.as_deref().unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(&data.visible[spans[0].range.clone()], "WARN");
        let s = SeverityStyle {
            foreground: Some(LoggerColor::Ansi(3)),
            ..Default::default()
        };
        let explicit = (0..MAX_SPANS)
            .map(|i| Span {
                range: i * 2..i * 2 + 1,
                style: Style::default(),
            })
            .collect::<Vec<_>>();
        let (result, limited) = compose(explicit.clone(), [(0..MAX_SPANS * 2, s)].into_iter());
        assert!(limited);
        assert_eq!(result, explicit);
    }
}
