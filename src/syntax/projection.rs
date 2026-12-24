//! Временная подсветка после изменения текста. Это перенос диапазонов,
//! а не лексический анализ: окончательный результат приходит с worker.

use std::ops::Range;

use super::{Analysis, Highlight, MAX_HIGHLIGHTS, MAX_SOURCE_BYTES};

struct Change {
    start: usize,
    old_end: usize,
    new_end: usize,
}

impl Change {
    fn between(before: &str, after: &str) -> Self {
        // Общие префикс/суффикс не пересекаются; их границы всегда
        // целые UTF-8 символы, даже когда совпала часть байтов emoji.
        let prefix = before
            .bytes()
            .zip(after.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let start = before.floor_char_boundary(prefix);
        let suffix = before[start..]
            .bytes()
            .rev()
            .zip(after[start..].bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let old_end = before.ceil_char_boundary(before.len() - suffix);
        let new_end = after.len() - (before.len() - old_end);
        debug_assert!(after.is_char_boundary(start) && after.is_char_boundary(new_end));
        Self {
            start,
            old_end,
            new_end,
        }
    }

    fn shift(&self, byte: usize) -> usize {
        self.new_end + (byte - self.old_end)
    }
}

/// Наследуем цвет только небольшого продолжения существующего токена.
/// Новые кавычки, разделители, пробелы, строки и произвольная вставка
/// могут изменить грамматику; до разбора их цвет неизвестен.
fn ordinary_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(c, '_' | '-')
        || (!c.is_ascii() && !c.is_control() && !c.is_whitespace())
}

fn word_fragment(text: &str) -> bool {
    text.len() <= 64 && text.chars().all(ordinary_char)
}

fn append<K: Copy + Eq>(spans: &mut Vec<Highlight<K>>, range: Range<usize>, kind: K) -> Option<()> {
    if range.is_empty() {
        return Some(());
    }
    if let Some(last) = spans.last_mut()
        && last.range.end == range.start
        && last.kind == kind
    {
        last.range.end = range.end;
        return Some(());
    }
    if spans.len() == MAX_HIGHLIGHTS {
        return None;
    }
    spans.push(Highlight { range, kind });
    Some(())
}

impl<H: Copy + Eq, D> Analysis<H, D> {
    /// Переносит только подсветку на новую версию. Ошибки и статус старой
    /// версии никогда не переносятся; виды ошибочных токенов можно
    /// нейтрализовать до повторной проверки.
    pub fn project_highlights(
        &self,
        before: &str,
        after: &str,
        inheritable: impl Fn(H) -> bool,
        provisional_kind: impl Fn(H) -> H,
    ) -> Option<Self> {
        if before.len() > MAX_SOURCE_BYTES || after.len() > MAX_SOURCE_BYTES {
            return None;
        }
        let change = Change::between(before, after);
        let mut spans =
            Vec::with_capacity(self.highlights.len().saturating_add(2).min(MAX_HIGHLIGHTS));
        for token in &self.highlights {
            if token.range.start >= change.start {
                break;
            }
            append(
                &mut spans,
                token.range.start..token.range.end.min(change.start),
                provisional_kind(token.kind),
            )?;
        }

        let inserted = &after[change.start..change.new_end];
        let removed = &before[change.start..change.old_end];
        if !inserted.is_empty() && word_fragment(inserted) && word_fragment(removed) {
            // На границе токена наследование разрешено только рядом с
            // обычным символом этого токена, но не закрывающей кавычкой.
            let around = self
                .highlights
                .partition_point(|token| token.range.end < change.start);
            if let Some(token) = self.highlights[around..]
                .iter()
                .take_while(|token| token.range.start <= change.start)
                .find(|token| {
                    let range = &token.range;
                    if range.end < change.old_end || !inheritable(token.kind) {
                        return false;
                    }
                    let interior = range.start < change.start && change.old_end < range.end;
                    let adjacent_left = range.start < change.start
                        && before[..change.start]
                            .chars()
                            .next_back()
                            .is_some_and(ordinary_char);
                    let adjacent_right = change.old_end < range.end
                        && before[change.old_end..]
                            .chars()
                            .next()
                            .is_some_and(ordinary_char);
                    interior || adjacent_left || adjacent_right
                })
            {
                append(
                    &mut spans,
                    change.start..change.new_end,
                    provisional_kind(token.kind),
                )?;
            }
        }

        let suffix = self
            .highlights
            .partition_point(|token| token.range.end <= change.old_end);
        for token in &self.highlights[suffix..] {
            append(
                &mut spans,
                change.shift(token.range.start.max(change.old_end))..change.shift(token.range.end),
                provisional_kind(token.kind),
            )?;
        }

        Some(Self {
            highlights: spans,
            ..Self::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::Diagnostic;

    #[test]
    fn keeps_unchanged_token_fragments_and_shifts_suffix_in_utf8() {
        let before = "key=Привет🚀\nnext=42";
        let after = "key=Привет😀新\nnext=42";
        let value_end = before.find('\n').unwrap();
        let number = before.find("42").unwrap();
        let analysis = Analysis {
            highlights: vec![
                Highlight {
                    range: 0..3,
                    kind: 1,
                },
                Highlight {
                    range: 4..value_end,
                    kind: 2,
                },
                Highlight {
                    range: number..before.len(),
                    kind: 3,
                },
            ],
            diagnostics: vec![Diagnostic {
                range: number..before.len(),
                kind: 1,
            }],
            ..Analysis::default()
        };
        let projected = analysis
            .project_highlights(before, after, |_| true, |kind| kind)
            .unwrap();
        assert_eq!(
            projected.highlights,
            [
                Highlight {
                    range: 0..3,
                    kind: 1
                },
                Highlight {
                    range: 4..after.find('\n').unwrap(),
                    kind: 2
                },
                Highlight {
                    range: after.find("42").unwrap()..after.len(),
                    kind: 3
                },
            ]
        );
        assert!(projected.diagnostics.is_empty());
    }

    #[test]
    fn unknown_paste_region_is_neutral_but_both_unchanged_sides_survive() {
        let before = "start=one\nend=two";
        let after = "start=one\nновое=🚀\nend=two";
        let analysis = Analysis::<_, ()> {
            highlights: vec![
                Highlight {
                    range: 0..9,
                    kind: 1,
                },
                Highlight {
                    range: 10..before.len(),
                    kind: 2,
                },
            ],
            diagnostics: vec![],
            ..Analysis::default()
        };
        let projected = analysis
            .project_highlights(before, after, |_| true, |kind| kind)
            .unwrap();
        assert_eq!(
            projected.highlights,
            [
                Highlight {
                    range: 0..9,
                    kind: 1
                },
                Highlight {
                    range: after.find("end").unwrap()..after.len(),
                    kind: 2
                },
            ]
        );
        let restored = projected
            .project_highlights(after, before, |_| true, |kind| kind)
            .unwrap();
        assert_eq!(restored.highlights, analysis.highlights);
    }

    #[test]
    fn does_not_inherit_after_closing_quote_or_into_delimiter() {
        let before = "\"x\"";
        let analysis = Analysis::<_, ()> {
            highlights: vec![Highlight {
                range: 0..before.len(),
                kind: 1,
            }],
            diagnostics: vec![],
            ..Analysis::default()
        };
        let after = "\"x\"k";
        let projected = analysis
            .project_highlights(before, after, |_| true, |kind| kind)
            .unwrap();
        assert_eq!(projected.highlights, analysis.highlights);
        let after = "\"x:\"";
        let projected = analysis
            .project_highlights(before, after, |_| true, |kind| kind)
            .unwrap();
        assert_eq!(
            projected.highlights,
            [
                Highlight {
                    range: 0..2,
                    kind: 1
                },
                Highlight {
                    range: 3..4,
                    kind: 1
                },
            ]
        );
    }

    #[test]
    fn empty_replaced_or_deleted_text_has_no_malformed_span() {
        let analysis = Analysis::<_, ()> {
            highlights: vec![Highlight {
                range: 0..4,
                kind: 1,
            }],
            diagnostics: vec![],
            ..Analysis::default()
        };
        for after in ["", "🚀", "😁a"] {
            let projected = analysis
                .project_highlights("😀", after, |_| true, |kind| kind)
                .unwrap();
            assert!(
                projected
                    .highlights
                    .iter()
                    .all(|span| after.get(span.range.clone()).is_some())
            );
        }
    }

    #[test]
    fn projection_stays_bounded_and_can_neutralize_stale_styles() {
        let before = "a".repeat(MAX_HIGHLIGHTS * 2);
        let analysis = Analysis::<_, ()> {
            highlights: (0..MAX_HIGHLIGHTS)
                .map(|i| Highlight {
                    range: i * 2..i * 2 + 2,
                    kind: i % 2,
                })
                .collect(),
            diagnostics: vec![],
            ..Analysis::default()
        };
        let mut after = before.clone();
        after.insert(1, ':');
        assert!(
            analysis
                .project_highlights(&before, &after, |_| true, |kind| kind)
                .is_none()
        );
        let projected = analysis
            .project_highlights(&before, &before, |_| true, |_| 1)
            .unwrap();
        assert_eq!(projected.highlights.len(), 1);
    }
}
