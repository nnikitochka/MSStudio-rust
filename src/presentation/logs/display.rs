//! Immutable, already projected read-only log page. Only the worker builds it.
#[cfg(test)]
use msstudio::{projects::LogPage, text_colors::parse};
use msstudio::{
    projects::{LogWindow, LoggerColor, LoggerProfile, SeverityStyle},
    text_colors::{
        ByteProjection, Color, FormatPolicy, MAX_SPANS, Span, Style, decode_log_bytes,
        parse_with_map,
    },
};
#[cfg(test)]
use std::borrow::Cow;
use std::{ops::Range, sync::Arc};

/// Sparse composition of malformed-byte decoding and the actual markup
/// parser, clipped to one verified raw window. Context is not selectable.
#[derive(Clone, Debug)]
pub(crate) struct LogByteMap {
    decoded: ByteProjection,
    markup: ByteProjection,
    raw_start: usize,
    raw_end: usize,
    visible_start: usize,
    visible: Arc<str>,
}
impl LogByteMap {
    pub(crate) fn raw_at(&self, visible: usize) -> usize {
        let local = self
            .visible
            .floor_char_boundary(visible.min(self.visible.len()));
        let raw = self
            .decoded
            .source_at(self.markup.source_at(self.visible_start + local));
        raw.clamp(self.raw_start, self.raw_end) - self.raw_start
    }
    pub(crate) fn visible_at(&self, raw: usize) -> usize {
        let raw = self.raw_start + raw.min(self.raw_end - self.raw_start);
        let visible = self.markup.visible_at(self.decoded.visible_at(raw));
        let local = visible
            .saturating_sub(self.visible_start)
            .min(self.visible.len());
        self.visible.floor_char_boundary(local)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct DisplayLogPage {
    /// Offsets and totals are always from the original stored document, not
    /// the potentially shorter display projection.
    pub offset: u64,
    pub end: u64,
    pub total: u64,
    pub anchor: u64,
    pub seek: bool,
    pub map: Option<Arc<LogByteMap>>,
    pub visible: Arc<str>,
    pub styles: Option<Arc<[Span]>>,
    pub lossy: bool,
    pub limited: bool,
    pub profile: Arc<LoggerProfile>,
}

impl DisplayLogPage {
    pub fn from_window(window: LogWindow, profile: Arc<LoggerProfile>) -> Self {
        let raw_start =
            usize::try_from(window.offset - window.context_start).expect("bounded context");
        let raw_end = usize::try_from(window.end - window.context_start).expect("bounded context");
        let lossy = std::str::from_utf8(&window.bytes[raw_start..raw_end]).is_err();
        let (decoded, decoded_map, _) = decode_log_bytes(&window.bytes);
        let (parsed, markup_map) = parse_with_map(&decoded, FormatPolicy::LOGS);
        let decoded_start = decoded_map.visible_at(raw_start);
        let decoded_end = decoded_map.visible_at(raw_end);
        let visible_start = markup_map.visible_at(decoded_start);
        let visible_end = markup_map.visible_at(decoded_end);
        let clip = visible_start..visible_end;
        let all = parsed.text.as_ref();
        // Do not classify a partial physical line as a new log header.
        // A proven preceding WARN/ERROR may carry its throwable style
        // into this window, only while the real stack-trace grammar matches.
        let explicit = parsed
            .spans
            .into_iter()
            .filter_map(|s| {
                clip_range(s.range, &clip).map(|range| Span {
                    range,
                    style: s.style,
                })
            })
            .collect();
        let (styles, severity_limited) = if parsed.limited {
            (explicit, false)
        } else {
            let mut raw_line_start = 0;
            let physical_lines = window
                .bytes
                .split_inclusive(|&b| b == b'\n')
                .map(|line| {
                    let start = raw_line_start;
                    raw_line_start += line.len();
                    markup_map.visible_at(decoded_map.visible_at(start))
                        ..markup_map.visible_at(decoded_map.visible_at(raw_line_start))
                })
                .skip(usize::from(!window.context_starts_line));
            compose(
                explicit,
                profile
                    .paint_physical_ranges(all, physical_lines)
                    .filter_map(|(range, style)| {
                        clip_range(range, &clip).map(|range| (range, style))
                    }),
            )
        };
        let visible: Arc<str> = Arc::from(&all[clip.clone()]);
        let map = if decoded_map.is_identity_in(raw_start..raw_end)
            && markup_map.is_identity_in(decoded_start..decoded_end)
            && raw_end - raw_start == visible.len()
        {
            None
        } else {
            Some(Arc::new(LogByteMap {
                decoded: decoded_map,
                markup: markup_map,
                raw_start,
                raw_end,
                visible_start,
                visible: visible.clone(),
            }))
        };
        Self {
            offset: window.offset,
            end: window.end,
            total: window.total,
            anchor: window.anchor,
            seek: window.seek,
            visible,
            styles: (!styles.is_empty()).then(|| Arc::from(styles)),
            lossy,
            limited: parsed.limited || severity_limited,
            profile,
            map,
        }
    }

    #[cfg(test)]
    fn new(page: LogPage, profile: Arc<LoggerProfile>) -> Self {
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
            end: page.next.unwrap_or(page.total),
            total: page.total,
            anchor: page.offset,
            seek: true,
            map: None,
            visible,
            styles: (!styles.is_empty()).then(|| Arc::from(styles)),
            lossy: page.lossy,
            limited: parsed.limited || severity_limited,
            profile,
        }
    }
}

fn clip_range(range: Range<usize>, clip: &Range<usize>) -> Option<Range<usize>> {
    let a = range.start.max(clip.start);
    let b = range.end.min(clip.end);
    (a < b).then(|| a - clip.start..b - clip.start)
}

pub(crate) fn severity_style(style: SeverityStyle) -> Style {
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

    fn window(raw: &[u8], start: usize, end: usize, complete: bool) -> LogWindow {
        LogWindow {
            offset: start as u64,
            end: end as u64,
            total: raw.len() as u64,
            anchor: start as u64,
            seek: true,
            context_start: 0,
            context_starts_line: complete,
            bytes: raw.to_vec(),
        }
    }
    #[test]
    fn rolling_raw_visible_coordinates_roundtrip_markup_invalid_bytes_and_context() {
        let raw = b"prefix \x1b[31mA\xff\xfeB\x1b[0m\\< &aC&rD\r\nnext";
        let start = raw.iter().position(|&b| b == b'A').unwrap();
        let end = raw.windows(4).position(|w| w == b"next").unwrap();
        let page = DisplayLogPage::from_window(
            window(raw, start, end, true),
            Arc::new(LoggerProfile::fallback()),
        );
        assert_eq!(&*page.visible, "A��B< CD\r\n");
        assert!(page.lossy);
        let map = page.map.as_ref().unwrap();
        for (byte, _) in page
            .visible
            .char_indices()
            .chain(std::iter::once((page.visible.len(), '\0')))
        {
            let raw = map.raw_at(byte);
            assert!(raw <= end - start);
            assert_eq!(map.visible_at(raw), byte, "byte {byte}");
        }
        assert_eq!(map.raw_at(0), 0);
        assert_eq!(map.raw_at(page.visible.len()), end - start);
        let status = |at| {
            page.styles
                .as_deref()
                .unwrap()
                .iter()
                .find(|r| r.range.contains(&at))
                .map(|r| r.style)
        };
        assert_eq!(status(0).unwrap().foreground, Some(Color::Ansi(1)));
        // A plain region following transformed context can use identity.
        let plain = DisplayLogPage::from_window(
            window(raw, end, raw.len(), true),
            Arc::new(LoggerProfile::fallback()),
        );
        assert_eq!(&*plain.visible, "next");
        assert!(plain.map.is_none() && !plain.lossy);
    }

    #[test]
    fn severity_is_inferred_from_real_preceding_header_not_partial_line() {
        let raw = b"[12:00:00] [Server thread/WARN]: text\r\n[12:00:01 INFO]: normal\n";
        let start = raw.windows(4).position(|b| b == b"WARN").unwrap();
        let known = DisplayLogPage::from_window(
            window(raw, start, raw.len(), true),
            Arc::new(LoggerProfile::fallback()),
        );
        assert!(known.map.is_none());
        assert_eq!(known.styles.as_ref().unwrap()[0].range, 0..4);
        assert_eq!(
            known.styles.as_ref().unwrap()[0].style.foreground,
            Some(Color::Ansi(11))
        );
        let partial = b"[12:00:00 WARN]: false tail of giant line\n[12:00:01 ERROR]: real\n";
        let unknown = DisplayLogPage::from_window(
            window(partial, 0, partial.len(), false),
            Arc::new(LoggerProfile::fallback()),
        );
        let painted: Vec<_> = unknown
            .styles
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| &unknown.visible[s.range.clone()])
            .collect();
        assert_eq!(painted, ["ERROR"]);
    }

    #[test]
    fn synthetic_display_newline_never_opens_a_false_severity_record() {
        let raw = b"partial<newline>[12:00:00 WARN]: fake\n[12:00:01 ERROR]: real\n";
        let page = DisplayLogPage::from_window(
            window(raw, 0, raw.len(), false),
            Arc::new(LoggerProfile::fallback()),
        );
        assert!(page.visible.contains("partial\n[12:00:00 WARN]"));
        let painted: Vec<_> = page
            .styles
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| &page.visible[s.range.clone()])
            .collect();
        assert_eq!(painted, ["ERROR"]);
        let map = page.map.as_ref().unwrap();
        let at = page.visible.find('\n').unwrap();
        assert_eq!(map.visible_at(map.raw_at(at)), at);
        assert_eq!(map.visible_at(map.raw_at(at + 1)), at + 1);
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
        assert_eq!((data.offset, data.end, data.total), (500, 600, 700));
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
        assert_eq!((data.offset, data.end, data.total), (77, 177, 277));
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
