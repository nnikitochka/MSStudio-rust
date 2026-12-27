//! Один поиск по неизменяемому снимку файла. Смещения всегда в байтах UTF-8.
use std::ops::Range;

use regex::{RegexBuilder, escape};
use unicode_general_category::{GeneralCategory, get_general_category};

pub(super) const QUERY_LIMIT: usize = 256;
pub(super) const REPLACEMENT_LIMIT: usize = 4096;
const MATCH_LIMIT: usize = 10_000;
const SCAN_BLOCK: usize = 64 * 1024;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::ui::editor) struct Options {
    pub case: bool,
    pub words: bool,
}

#[derive(Default)]
pub(in crate::ui::editor) struct Matches {
    pub ranges: Vec<Range<usize>>,
    pub limited: bool,
}

impl Matches {
    pub fn collect(text: &str, query: &str, options: Options) -> Self {
        Self::collect_up_to(text, query, options, MATCH_LIMIT)
    }

    fn collect_up_to(text: &str, query: &str, options: Options, limit: usize) -> Self {
        if query.is_empty() || query.chars().count() > QUERY_LIMIT || query.contains(['\n', '\r']) {
            return Self::default();
        }
        Self::scan_literal(text, query, options, limit, true, || false).unwrap_or_default()
    }

    /// Выделение не проходит через ограничения текстового поля поиска и
    /// не копирует документ для сравнения регистра. Остановка атомарна:
    /// на 51-м совпадении не публикуются даже первые 50.
    pub(in crate::ui::editor) fn selection_occurrences(
        text: &str,
        selection: Range<usize>,
        options: Options,
        cancelled: impl FnMut() -> bool,
    ) -> Option<Vec<Range<usize>>> {
        let query = text.get(selection.clone())?;
        if query.trim().is_empty() || query.contains('\n') {
            return Some(Vec::new());
        }
        let result = Self::scan_literal(text, query, options, 50, false, cancelled)?;
        if result.limited {
            return Some(Vec::new());
        }
        let mut ranges = result.ranges;
        ranges.retain(|range| range != &selection);
        Some(ranges)
    }

    fn scan_literal(
        text: &str,
        query: &str,
        options: Options,
        limit: usize,
        allow_document_copy: bool,
        mut cancelled: impl FnMut() -> bool,
    ) -> Option<Self> {
        if cancelled() {
            return None;
        }
        let mut result = Self::default();
        let ascii = (allow_document_copy
            && !options.case
            && query.is_ascii()
            && text.len() as u64 <= msstudio::projects::MAX_FILE_BYTES
            && text.is_ascii())
        .then(|| (text.to_ascii_lowercase(), query.to_ascii_lowercase()));
        let pattern = if options.case || ascii.is_some() {
            None
        } else {
            // Экранированный литерал, не произвольное выражение. Unicode simple
            // case folding не теряет исходные границы (например, k ↔ K).
            Some(
                RegexBuilder::new(&escape(query))
                    .case_insensitive(true)
                    .build()
                    .ok()?,
            )
        };
        let (search_text, search_query) = ascii.as_ref().map_or((text, query), |(text, query)| {
            (text.as_str(), query.as_str())
        });
        let mut from = 0;
        let mut block_end = if allow_document_copy { text.len() } else { 0 };
        let mut search_end = block_end;
        while from < text.len() {
            if cancelled() {
                return None;
            }
            if from >= block_end {
                block_end = text.ceil_char_boundary((from + SCAN_BLOCK).min(text.len()));
                // Длина UTF-8 после Unicode case folding может отличаться.
                // Запас нужен только для совпадения, начатого в этом блоке.
                search_end =
                    text.ceil_char_boundary((block_end + 4 * search_query.len()).min(text.len()));
            }
            let search = &search_text[from..search_end];
            let found = if let Some(pattern) = &pattern {
                pattern
                    .find(search)
                    .map(|found| from + found.start()..from + found.end())
            } else {
                search.find(search_query).map(|index| {
                    let start = from + index;
                    start..start + search_query.len()
                })
            };
            let Some(range) = found.filter(|range| range.start < block_end) else {
                from = block_end;
                continue;
            };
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
        Some(result)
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
    fn selection_occurrences_literal_case_word_and_nonoverlapping() {
        let text = "a.a A.A xa.a a.a_ (a.a)\nёж ЁЖ ёжик";
        let found = |range, options| {
            Matches::selection_occurrences(text, range, options, || false)
                .unwrap()
                .into_iter()
                .map(|range| &text[range])
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found(0..3, Options::default()),
            ["A.A", "a.a", "a.a", "a.a"]
        );
        assert_eq!(
            found(
                0..3,
                Options {
                    words: true,
                    case: true
                }
            ),
            ["a.a"]
        );
        let at = text.find("ёж").unwrap();
        assert_eq!(
            found(
                at..at + 4,
                Options {
                    words: true,
                    case: false
                }
            ),
            ["ЁЖ"]
        );
        let overlapping =
            Matches::selection_occurrences("aaaaa", 1..3, Options::default(), || false);
        assert_eq!(overlapping.unwrap(), [0..2, 2..4]);
        for range in [0..0, 3..4, 17..25] {
            let text = "abc                \ndefgh";
            assert!(
                Matches::selection_occurrences(text, range, Options::default(), || false)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn selection_occurrences_drop_all_on_51st_and_do_not_limit_query_length() {
        let fifty = "x ".repeat(50);
        let fifty_one = format!("{fifty}x");
        let matches = |text| {
            Matches::selection_occurrences(text, 0..1, Options::default(), || false).unwrap()
        };
        assert_eq!(matches(&fifty).len(), 49);
        assert!(matches(&fifty_one).is_empty());

        let query = "Ё.m?".repeat(96);
        let alternate = query.to_lowercase();
        let text = format!("{query}\n{alternate}");
        let got =
            Matches::selection_occurrences(&text, 0..query.len(), Options::default(), || false);
        assert_eq!(
            got.unwrap().as_slice(),
            std::slice::from_ref(&(query.len() + 1..text.len()))
        );
    }

    #[test]
    fn selection_scan_cancels_between_blocks_and_preserves_cross_boundary_matches() {
        let text = format!("Kabc {}KAbc", " ".repeat(SCAN_BLOCK - 7));
        let got = Matches::selection_occurrences(&text, 0..4, Options::default(), || false);
        assert_eq!(
            got.unwrap().as_slice(),
            std::slice::from_ref(&(text.find('K').unwrap()..text.len()))
        );
        let no_match = format!("key {}", " ".repeat(4 * SCAN_BLOCK));
        let mut calls = 0;
        let stopped = Matches::selection_occurrences(&no_match, 0..3, Options::default(), || {
            calls += 1;
            calls == 4
        });
        assert!(stopped.is_none());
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
