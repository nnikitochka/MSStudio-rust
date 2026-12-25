//! Диапазоны расширения выделения на одном снимке UTF-8. Не знают о
//! каретке egui, не вызывают парсер и не изменяют документ.

use std::ops::Range;

use unicode_general_category::{GeneralCategory, get_general_category};

use super::{PreviewText, SyntaxFormat, analysis::SelectionLexeme};

pub(crate) fn word_char(c: char) -> bool {
    matches!(
        get_general_category(c),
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

fn horizontal(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

fn around(
    source: &str,
    at: usize,
    bounds: Range<usize>,
    part: impl Fn(char) -> bool,
) -> Range<usize> {
    let before = source[bounds.start..at]
        .chars()
        .rev()
        .take_while(|&ch| part(ch))
        .map(char::len_utf8)
        .sum::<usize>();
    let after = source[at..bounds.end]
        .chars()
        .take_while(|&ch| part(ch))
        .map(char::len_utf8)
        .sum::<usize>();
    at - before..at + after
}

fn contains(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn quote_content(
    source: &str,
    literal: &Range<usize>,
    format: SyntaxFormat,
) -> Option<Range<usize>> {
    let text = source.get(literal.clone())?;
    let triple = matches!(format, SyntaxFormat::Toml | SyntaxFormat::Hocon)
        && ((text.starts_with("\"\"\"") && text.ends_with("\"\"\""))
            || (text.starts_with("'''") && text.ends_with("'''")));
    let width = if triple { 3 } else { 1 };
    (text.len() >= width * 2
        && matches!(text.as_bytes().first(), Some(b'\'' | b'"'))
        && text.as_bytes().first() == text.as_bytes().last())
    .then(|| literal.start + width..literal.end - width)
}

// Рядовой PSI-обработчик IDEA добавляет полный ряд, если у узла на
// обоих краях строки только отступы; если собственной строки нет,
// допускается расширение одного свободного края.
fn node_candidates(source: &str, mut node: Range<usize>, consider: &mut impl FnMut(Range<usize>)) {
    if source.as_bytes().get(node.end.saturating_sub(1)) == Some(&b'\n') {
        node.end -= 1;
    }
    let before = source[..node.start].trim_end_matches(horizontal).len();
    let after = source.len() - source[node.end..].trim_start_matches(horizontal).len();
    let at_start = before == 0 || source.as_bytes()[before - 1] == b'\n';
    let at_end = after == source.len() || source.as_bytes()[after] == b'\n';
    let single_line = !source[node.clone()].contains('\n');
    if single_line || !at_start || !at_end {
        consider(node.clone());
    }
    if at_start && at_end || !single_line && (at_start || at_end) {
        consider(
            if at_start { before } else { node.start }..if at_end {
                (after + 1).min(source.len())
            } else {
                node.end
            },
        );
    }
}

fn prose_candidates(
    source: &str,
    probe: usize,
    bounds: Range<usize>,
    consider: &mut impl FnMut(Range<usize>),
) {
    if !(bounds.start <= probe && probe <= bounds.end) {
        return;
    }
    let left = source[bounds.start..probe]
        .rfind("\n\n")
        .map_or(bounds.start, |i| bounds.start + i + 2);
    let right = source[probe..bounds.end]
        .find("\n\n")
        .map_or(bounds.end, |i| probe + i);
    if left > right {
        return;
    }
    let paragraph = left..right;
    let bytes = source.as_bytes();
    let sentence_ending = |i: usize| {
        matches!(bytes[i], b'.' | b'!' | b'?')
            && source[i + 1..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
    };
    // Как у обработчика прозы в IDEA, поиск предложения
    // ограничен ±1000, чтобы не обходить огромный абзац.
    let low = source.ceil_char_boundary(probe.saturating_sub(1000).max(left));
    let high = source.floor_char_boundary(probe.saturating_add(1000).min(right));
    let sentence_left = (low..probe)
        .rev()
        .find(|&i| sentence_ending(i))
        .map(|i| i + 1)
        .or((low == left).then_some(low));
    let sentence_right = (probe..high)
        .find(|&i| sentence_ending(i))
        .map(|i| i + 1)
        .or((high == right).then_some(high));
    if let Some((a, b)) = sentence_left.zip(sentence_right) {
        let start = b - source[a..b].trim_start().len();
        consider(start..b);
    }
    // NaturalLanguageTextSelectioner предлагает содержимое парных знаков,
    // затем сами знаки, если внутри нет другой закрывающей пары.
    for (open, close) in [('"', '"'), ('(', ')'), ('<', '>'), ('[', ']')] {
        let Some(start) = source[left..probe].rfind(open).map(|i| left + i) else {
            continue;
        };
        let Some(end) = source[probe..right].find(close).map(|i| probe + i) else {
            continue;
        };
        let inside = start + open.len_utf8()..end;
        if inside.start <= probe
            && !source[inside.start..probe].contains(close)
            && !source[probe..inside.end].contains(open)
        {
            consider(inside);
            consider(start..end + close.len_utf8());
        }
    }
    consider(paragraph);
}

impl PreviewText {
    /// Берёт ближайший вложенный/охватывающий диапазон у исходной каретки.
    /// Формат известен и без свежего анализа; структурные узлы доступны
    /// только из актуального анализа, иначе используем сам текст.
    pub(in crate::workspace) fn selection_step(
        &self,
        anchor: usize,
        current: Range<usize>,
        shrink: bool,
    ) -> Option<Range<usize>> {
        let plain = self.syntax_format().is_none();
        let source = &*self.text;
        if source.is_empty() || shrink && current.is_empty() {
            return None;
        }
        let anchor = source.floor_char_boundary(anchor.min(source.len()));
        let left = source[..anchor].chars().next_back();
        let right = source[anchor..].chars().next();
        let previous_word_edge = left.is_some_and(word_char) && !right.is_some_and(word_char);
        let after_token = right.is_some_and(char::is_whitespace)
            && left.is_some_and(|char| !char.is_whitespace());
        let probe = if previous_word_edge
            || after_token
            || right.is_none() && left.is_some_and(|c| !c.is_whitespace())
        {
            anchor - left.map_or(0, char::len_utf8)
        } else {
            anchor
        };

        let mut best: Option<Range<usize>> = None;
        let mut consider = |candidate: Range<usize>| {
            if candidate.is_empty()
                || candidate == current
                || source.get(candidate.clone()).is_none()
            {
                return;
            }
            let eligible = if shrink {
                contains(&current, &candidate)
                    && candidate.start <= anchor
                    && anchor <= candidate.end
                    && best.as_ref().is_none_or(|old| contains(&candidate, old))
            } else {
                contains(&candidate, &current)
                    && best.as_ref().is_none_or(|old| contains(old, &candidate))
            };
            if eligible {
                best = Some(candidate);
            }
        };

        let mut innermost = None;
        let mut quote = None;
        let analysis = self.analysis();
        let lexeme = analysis.and_then(|analysis| analysis.selection_lexeme(source, probe));
        match &lexeme {
            Some(SelectionLexeme::Punctuation(range)) => {
                innermost = Some(range.clone());
                node_candidates(source, range.clone(), &mut consider);
            }
            Some(SelectionLexeme::Comment { token, group }) => {
                innermost = Some(token.clone());
                // У комментария есть отдельные word/sentence и целая цепочка
                // соседних комментариев; не перепрыгиваем сразу к документу.
                consider(around(source, probe, token.clone(), |c| {
                    word_char(c) || c == '\''
                }));
                consider(around(source, probe, token.clone(), |c| {
                    word_char(c) || matches!(c, '\'' | '-')
                }));
                if source[token.clone()].starts_with("/*") && source[token.clone()].ends_with("*/")
                {
                    consider(token.start + 2..token.end - 2);
                }
                prose_candidates(source, probe, token.clone(), &mut consider);
                node_candidates(source, token.clone(), &mut consider);
                node_candidates(source, group.clone(), &mut consider);
            }
            None => {}
        }
        if let Some(analysis) = analysis {
            analysis.selection_ranges(probe, |range, quoted| {
                innermost.get_or_insert(range.clone());
                if quoted && let Some(interior) = quote_content(source, &range, analysis.format()) {
                    quote.get_or_insert(interior.clone());
                    // JSON и TOML регистрируют обработчики содержимого строки;
                    // у YAML отдельного обработчика литералов нет.
                    if analysis.format() != SyntaxFormat::Yaml {
                        consider(interior);
                    }
                }
                node_candidates(source, range, &mut consider);
            });
        }
        let line = self.line_range(self.line_index(probe));
        let base = quote
            .clone()
            .filter(|range| range.contains(&probe))
            .or(innermost.clone())
            .unwrap_or_else(|| line.clone());
        let [before, after] = analysis.map_or([None, None], |a| a.selection_escapes(probe));
        if let Some(escape) = after.as_ref().filter(|range| range.contains(&probe)) {
            consider(escape.clone());
        } else if source.is_char_boundary(probe) && base.start <= probe && probe <= base.end {
            let from = before
                .filter(|range| base.start < range.end)
                .map_or(base.start, |range| range.end);
            let to = after
                .filter(|range| range.start < base.end)
                .map_or(base.end, |range| range.start);
            if from <= probe && probe <= to && source.get(from..to).is_some() {
                consider(around(source, probe, from..to, |c| {
                    word_char(c) || plain && c == '\''
                }));
                if plain {
                    consider(around(source, probe, from..to, |c| {
                        word_char(c) || matches!(c, '\'' | '-')
                    }));
                }
                if (right.is_some_and(horizontal)
                    || left.is_some_and(horizontal) && right.is_none_or(char::is_whitespace))
                    && !previous_word_edge
                    && !after_token
                {
                    consider(around(
                        source,
                        anchor.clamp(line.start, line.end),
                        line.clone(),
                        horizontal,
                    ));
                }
            }
        }
        if innermost.is_none() || analysis.is_none() {
            consider(line);
            prose_candidates(source, probe, 0..source.len(), &mut consider);
        }
        consider(0..source.len());
        best.or_else(|| shrink.then_some(anchor..anchor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn ranges(file: &str, input: &str, expected: &[&str]) {
        let anchor = input.find('|').unwrap();
        let source = input.replacen('|', "", 1);
        let doc = PreviewText::for_path(source, Path::new(file));
        let mut range = anchor..anchor;
        for expected in expected {
            range = doc.selection_step(anchor, range, false).unwrap();
            assert_eq!(&doc.text[range.clone()], *expected, "после Ctrl+W в {file}");
        }
        let eof = 0..doc.text.len();
        assert_eq!(doc.selection_step(anchor, eof, false), None);
    }

    #[test]
    fn structure_selects_scalars_literals_keys_pairs_and_containers() {
        let yml = "server:\n  name: \"hello world\"\n  port: 25565\nother: true\n";
        for (marker, expected) in [
            (
                "hel|lo",
                vec![
                    "hello",
                    "\"hello world\"",
                    "name: \"hello world\"",
                    "  name: \"hello world\"\n",
                    "  name: \"hello world\"\n  port: 25565\n",
                    "server:\n  name: \"hello world\"\n  port: 25565\n",
                ],
            ),
            (
                "na|me",
                vec!["name", "name: \"hello world\"", "  name: \"hello world\"\n"],
            ),
            ("255|65", vec!["25565", "port: 25565", "  port: 25565\n"]),
        ] {
            ranges(
                "server.yml",
                &yml.replacen(&marker.replace('|', ""), marker, 1),
                &expected,
            );
        }
        ranges(
            "settings.toml",
            "serde = \"1|.0.104\"\n",
            &["1", "1.0.104", "\"1.0.104\"", "serde = \"1.0.104\""],
        );
        ranges(
            "settings.toml",
            "key = \"foo |\\u002D bar\"\n",
            &["\\u002D", "foo \\u002D bar"],
        );
        ranges(
            "settings.json",
            "[\n  \"\\tree \\nod|e\"\n]",
            &["ode", "\\tree \\node", "\"\\tree \\node\""],
        );
        ranges(
            "settings.json",
            "{\"n|ame\": \"hello world\"}",
            &["name", "\"name\"", "\"name\": \"hello world\""],
        );
        ranges(
            "settings.json",
            "{\"name\": {\"n\": -1|2}}",
            &[
                "12",
                "-12",
                "\"n\": -12",
                "{\"n\": -12}",
                "\"name\": {\"n\": -12}",
            ],
        );
        ranges(
            "server.properties",
            "server.name=Пр|ивет мир\nserver.port=25565\n",
            &["Привет", "Привет мир", "server.name=Привет мир"],
        );
        ranges(
            "server.conf",
            "server { name = \"hel|lo world\" }\n",
            &[
                "hello",
                "hello world",
                "\"hello world\"",
                "name = \"hello world\"",
                "{ name = \"hello world\" }",
            ],
        );
    }

    #[test]
    fn idea_lexeme_comments_whitespace_and_error_recovery_steps() {
        ranges(
            "config.yml",
            "section: |[one, two]\nlast: ok\n",
            &["[", "[one, two]", "section: [one, two]"],
        );
        ranges("config.json", "{\"a\"|: 1}", &[":", "\"a\": 1"]);
        ranges("config.toml", "a |= 1\nb = 2", &["=", "a = 1"]);
        ranges("config.properties", "a |= 1\nb = 2", &["=", "a = 1"]);
        ranges("config.conf", "a |= 1\nb = 2", &["=", "a = 1"]);
        ranges(
            "config.yml",
            "# fir|st comment\n# second comment\na: 1\n",
            &[
                "first",
                "# first comment",
                "# first comment\n",
                "# first comment\n# second comment\n",
            ],
        );
        ranges(
            "config.properties",
            "# fir|st comment\n# second comment\na=1\n",
            &[
                "first",
                "# first comment",
                "# first comment\n",
                "# first comment\n# second comment\n",
            ],
        );
        ranges(
            "readme.txt",
            "note (hel|lo world).",
            &["hello", "hello world", "(hello world)"],
        );
        ranges("readme.txt", "word  |\nnext", &["  "]);
        ranges(
            "config.json",
            "{\"name\": \"hel|lo world\", \"bad\": }",
            &[
                "hello",
                "hello world",
                "\"hello world\"",
                "\"name\": \"hello world\"",
            ],
        );
        ranges("config.yml", "a: 1\nb: 2\n|", &["a: 1\nb: 2\n"]);
    }

    #[test]
    fn punctuation_spaces_unicode_and_pending_edits_are_safe() {
        ranges(
            "readme.txt",
            "Фраза с пр|иветом.\n\nНовый абзац.",
            &["приветом", "Фраза с приветом."],
        );
        ranges("readme.txt", "Раз  |  два\n\nТри", &["    ", "Раз    два"]);
        ranges(
            "server.yml",
            "name: \"hello world\"|   # comment",
            &["\"hello world\"", "name: \"hello world\""],
        );
        ranges(
            "broken.toml",
            "name = \"unfi|nished",
            &["unfinished", "name = \"unfinished"],
        );
        let doc = PreviewText::for_path("server:\n  na: old\n".into(), Path::new("x.yml"))
            .projected_for_test("server:\n  café: emoji 🐱\n".into());
        let anchor = doc.text.find('é').unwrap();
        let word = doc.selection_step(anchor, anchor..anchor, false).unwrap();
        assert_eq!(&doc.text[word.clone()], "café");
        assert_eq!(
            &doc.text[doc.selection_step(anchor, word, false).unwrap()],
            "  café: emoji 🐱"
        );
    }
}
