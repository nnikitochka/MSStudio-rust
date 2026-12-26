//! Один поиск по неизменяемому снимку файла. Смещения всегда в байтах UTF-8.
use std::ops::Range;

use regex::{RegexBuilder, escape};
use unicode_general_category::{GeneralCategory, get_general_category};

pub(super) const QUERY_LIMIT: usize = 256;
pub(super) const REPLACEMENT_LIMIT: usize = 4096;
const MATCH_LIMIT: usize = 10_000;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Options {
    pub case: bool,
    pub words: bool,
}

#[derive(Default)]
pub(super) struct Matches {
    pub ranges: Vec<Range<usize>>,
    pub limited: bool,
}

impl Matches {
    pub fn collect(text: &str, query: &str, options: Options) -> Self {
        Self::collect_up_to(text, query, options, MATCH_LIMIT)
    }

    fn collect_up_to(text: &str, query: &str, options: Options, limit: usize) -> Self {
        let mut result = Self::default();
        if query.is_empty() || query.chars().count() > QUERY_LIMIT || query.contains(['\n', '\r']) {
            return result;
        }
        let ascii = (!options.case
            && query.is_ascii()
            && text.len() as u64 <= msstudio::projects::MAX_FILE_BYTES
            && text.is_ascii())
        .then(|| (text.to_ascii_lowercase(), query.to_ascii_lowercase()));
        let pattern = if options.case || ascii.is_some() {
            None
        } else {
            // Экранированный литерал, не произвольное выражение. Unicode simple
            // case folding не теряет исходные границы (например, k ↔ K).
            RegexBuilder::new(&escape(query))
                .case_insensitive(true)
                .build()
                .ok()
        };
        let (search_text, search_query) = ascii.as_ref().map_or((text, query), |(text, query)| {
            (text.as_str(), query.as_str())
        });
        let mut from = 0;
        while from < text.len() {
            let found = if let Some(pattern) = &pattern {
                pattern.find_at(text, from).map(|found| found.range())
            } else {
                search_text[from..].find(search_query).map(|index| {
                    let start = from + index;
                    start..start + search_query.len()
                })
            };
            let Some(range) = found else { break };
            if options.words && !whole_word(text, &range) {
                // Отброшенное совпадение может перекрывать следующее.
                from = range.start + text[range.start..].chars().next().unwrap().len_utf8();
                continue;
            }
            if result.ranges.len() == limit {
                result.limited = true;
                break;
            }
            from = range.end;
            result.ranges.push(range);
        }
        result
    }

    pub fn near(&self, byte: usize) -> Option<usize> {
        (!self.ranges.is_empty())
            .then(|| self.ranges.partition_point(|range| range.end <= byte) % self.ranges.len())
    }

    pub fn step(&self, current: Option<usize>, back: bool) -> Option<usize> {
        let count = self.ranges.len();
        if count == 0 {
            return None;
        }
        Some(match (current, back) {
            (None, false) => 0,
            (None, true) => count - 1,
            (Some(index), false) => (index + 1) % count,
            (Some(index), true) => (index + count - 1) % count,
        })
    }

    pub fn replacement(
        &self,
        text: &str,
        current: Option<usize>,
        all: bool,
        replacement: &str,
        max_bytes: usize,
    ) -> Option<Edit> {
        let ranges = if all {
            if self.limited {
                return None;
            }
            self.ranges.as_slice()
        } else {
            std::slice::from_ref(self.ranges.get(current?)?)
        };
        let start = ranges.first()?.start;
        let end = ranges.last()?.end;
        let removed = ranges.iter().map(Range::len).sum::<usize>();
        let inserted = ranges.len().checked_mul(replacement.len())?;
        if text.len() - removed + inserted > max_bytes {
            return None;
        }
        let output_size = end - start - removed + inserted;
        if max_bytes as u64 > msstudio::projects::MAX_FILE_BYTES
            && end - start + output_size
                > msstudio::editor_engine::MAX_UNDO_BYTES.saturating_sub(128)
        {
            return None;
        }
        let mut output = String::with_capacity(output_size);
        let mut cursor = start;
        for range in ranges {
            output.push_str(&text[cursor..range.start]);
            output.push_str(replacement);
            cursor = range.end;
        }
        Some(Edit {
            range: start..end,
            text: output,
        })
    }
}

pub(in crate::ui::editor) struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

fn whole_word(text: &str, range: &Range<usize>) -> bool {
    let found = &text[range.clone()];
    let first = found.chars().next().unwrap();
    let last = found.chars().next_back().unwrap();
    let mut before = text[..range.start].chars().rev();
    let start = before.next().is_none_or(|previous| {
        if word(first) {
            !word(previous) || before.next() == Some('\\')
        } else {
            previous != first
        }
    });
    let end = text[range.end..].chars().next().is_none_or(|next| {
        if word(last) {
            !word(next)
        } else {
            next != last
        }
    });
    start && end
}

fn word(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::LetterNumber
            | GeneralCategory::DecimalNumber
            | GeneralCategory::CurrencySymbol
            | GeneralCategory::ConnectorPunctuation
            | GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::Format
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_ranges_case_and_words_keep_source_bytes() {
        let text = "ЁЖ ёж ЁЖик ёж_ K k K e\u{301}";
        let options = Options {
            words: true,
            ..Default::default()
        };
        let found = |query, options| {
            Matches::collect(text, query, options)
                .ranges
                .into_iter()
                .map(|range| &text[range])
                .collect::<Vec<_>>()
        };
        assert_eq!(found("ёж", options), ["ЁЖ", "ёж"]);
        assert_eq!(found("k", options), ["K", "k", "K"]);
        assert_eq!(found("e", options), Vec::<&str>::new());
        assert_eq!(
            found(
                "ёж",
                Options {
                    case: true,
                    ..options
                }
            ),
            ["ёж"]
        );
    }

    #[test]
    fn configuration_punctuation_and_overlapping_word_candidates_follow_idea() {
        let options = Options {
            words: true,
            ..Default::default()
        };
        assert_eq!(
            Matches::collect("a-b -- c", "-", options).ranges,
            std::slice::from_ref(&(1..2))
        );
        assert_eq!(
            Matches::collect("xa.a.a", "a.a", options).ranges,
            std::slice::from_ref(&(3..6))
        );
        assert_eq!(
            Matches::collect(r"key$foo \xfoo", "foo", options).ranges,
            std::slice::from_ref(&(10..13))
        );
    }

    #[test]
    fn stops_at_the_real_limit_and_never_partially_replaces_all() {
        let limited = Matches::collect_up_to("a a a", "a", Options::default(), 2);
        assert!(limited.limited);
        assert!(
            limited
                .replacement("a a a", Some(0), true, "b", 100)
                .is_none()
        );
        let exact = Matches::collect_up_to("a a", "a", Options::default(), 2);
        assert!(!exact.limited);
        assert!(exact.replacement("a a", Some(0), true, "long", 8).is_none());
        let edit = exact.replacement("a a", Some(0), true, "🌳", 9).unwrap();
        assert_eq!(edit.range, 0..3);
        assert_eq!(edit.text, "🌳 🌳");
        assert_eq!(edit.range.start + edit.text.len(), 9);
    }

    #[test]
    fn large_word_search_can_reject_every_candidate() {
        let start = std::time::Instant::now();
        let text = "a".repeat(1024 * 1024);
        let matches = Matches::collect(
            &text,
            "Aa",
            Options {
                words: true,
                case: false,
            },
        );
        assert!(matches.ranges.is_empty() && !matches.limited);
        eprintln!(
            "1 MiB ASCII, all candidates rejected: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn full_find_replaces_one_match_but_bounds_a_large_combined_undo() {
        let text = format!("Needle{}needle", "x".repeat(3 * 1024 * 1024));
        let found = Matches::collect(&text, "needle", Options::default());
        assert_eq!(found.ranges.len(), 2);
        let limit = 5 * 1024 * 1024;
        assert!(
            found
                .replacement(&text, Some(0), false, "found", limit)
                .is_some()
        );
        assert!(
            found
                .replacement(&text, Some(0), true, "found", limit)
                .is_none()
        );
    }

    #[test]
    fn empty_missing_and_wrapping_are_total() {
        for query in ["", "B", "a\n"] {
            let empty = Matches::collect("a a", query, Options::default());
            assert_eq!(empty.near(0), None);
            assert_eq!(empty.step(None, true), None);
        }
        let matches = Matches::collect("a a a", "a", Options::default());
        assert_eq!(matches.near(1), Some(1));
        assert_eq!(matches.near(5), Some(0));
        assert_eq!(matches.step(Some(2), false), Some(0));
        assert_eq!(matches.step(Some(0), true), Some(2));
        let edit = matches
            .replacement("a a a", Some(1), false, "ax", 10)
            .unwrap();
        assert_eq!(edit.range.start + edit.text.len(), 4);
        assert_eq!((edit.range, edit.text), (2..3, "ax".into()));
    }
}
