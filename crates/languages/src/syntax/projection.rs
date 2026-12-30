//! Временная подсветка после изменения текста. Это перенос диапазонов,
//! а не повторный анализ: окончательный результат приходит с worker.

use std::ops::Range;

use super::{Analysis, Diagnostic, Highlight, MAX_HIGHLIGHTS, MAX_SOURCE_BYTES};

/// Проверяемая преемственность визуальных данных, не структуры анализатора.
#[derive(Debug)]
pub(crate) struct VisualEvidence<D> {
    pub(crate) strings: Vec<Range<u32>>,
    pub(crate) numbers: Vec<Range<u32>>,
    pub(super) certified: bool,
    pub(super) errors: Vec<Diagnostic<D>>,
    pub(super) sticky: crate::folding::StickyIndex,
}

impl<D> Default for VisualEvidence<D> {
    fn default() -> Self {
        Self {
            strings: Vec::new(),
            numbers: Vec::new(),
            certified: false,
            errors: Vec::new(),
            sticky: Default::default(),
        }
    }
}

impl<D> VisualEvidence<D> {
    pub(super) fn bytes(&self) -> usize {
        size_of_val(self.sticky.scopes())
            + (self.strings.capacity() + self.numbers.capacity()) * size_of::<Range<u32>>()
            + self.errors.capacity() * size_of::<Diagnostic<D>>()
    }
}

/// Общая проекция неизменённых UTF-8 диапазонов между двумя снимками одного документа.
pub struct Change {
    start: usize,
    old_end: usize,
    new_end: usize,
}

impl Change {
    pub fn between(before: &str, after: &str) -> Self {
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

    /// Внутри этого интервала поздний снимок не доказывает тождество
    /// отдельных строк: между версиями могло быть несколько правок.
    pub fn new_region(&self) -> Range<usize> {
        self.start..self.new_end
    }

    pub fn unchanged(&self, range: Range<usize>) -> Option<Range<usize>> {
        if range.end <= self.start {
            Some(range)
        } else if range.start >= self.old_end {
            Some(self.shift(range.start)..self.shift(range.end))
        } else {
            None
        }
    }

    fn inside(&self, range: &Range<usize>) -> bool {
        range.start <= self.start && self.old_end <= range.end
    }

    fn mapped_region(&self, range: Range<usize>) -> Option<Range<usize>> {
        if self.inside(&range) {
            Some(range.start..self.shift(range.end))
        } else {
            self.unchanged(range)
        }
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

impl<H: Copy + Eq, D: Copy + Eq> Analysis<H, D> {
    /// Между несколькими правками live-проекция уже знает цвета отдельных
    /// незатронутых токенов. Не сбрасываем их из-за единого diff с worker.
    /// Вызывается только для двух рисунков в координатах одного live buffer.
    pub fn retain_intervening_colors(
        &mut self,
        live: &Self,
        gap: Range<usize>,
        neutral: impl Fn(H) -> H,
    ) {
        if gap.is_empty() || live.highlights.is_empty() {
            return;
        }
        let start = self
            .highlights
            .partition_point(|h| h.range.end <= gap.start);
        if self
            .highlights
            .get(start)
            .is_some_and(|h| h.range.start < gap.end)
        {
            // Внутренность уже унаследована целиком (однородный token).
            return;
        }
        let l = live
            .highlights
            .partition_point(|h| h.range.end <= gap.start);
        let r = live.highlights.partition_point(|h| h.range.start < gap.end);
        if l >= r || self.highlights.len().saturating_add(r - l) > MAX_HIGHLIGHTS {
            return;
        }
        self.highlights.splice(
            start..start,
            live.highlights[l..r].iter().map(|h| Highlight {
                range: h.range.start.max(gap.start)..h.range.end.min(gap.end),
                kind: neutral(h.kind),
            }),
        );
    }

    /// Внутри общего diff могут оставаться совершенно неизменённые байты.
    /// Возвращаем именно цвет и диагностику завершённого worker через
    /// геометрию реальных правок, не старые марки из live-проекции.
    pub fn restore_mapped_regions(
        &mut self,
        completed: &Self,
        gap: Range<usize>,
        map: &msstudio_editor::editor_engine::SourceMap,
        neutral: impl Fn(H) -> H,
    ) {
        if gap.is_empty() {
            return;
        }
        let mut blocks = map
            .regions()
            .iter()
            .filter_map(|(old, start)| {
                let lo = (*start).max(gap.start);
                let hi = (start + old.len()).min(gap.end);
                (lo < hi).then(|| (old.start + (lo - start), lo..hi))
            })
            .peekable();
        if blocks.peek().is_none() {
            return;
        }

        fn copy<H: Copy + Eq>(
            spans: &[Highlight<H>],
            range: Range<usize>,
            start: usize,
            out: &mut Vec<Highlight<H>>,
            role: impl Fn(&Highlight<H>) -> H,
        ) -> Option<()> {
            let i = spans.partition_point(|h| h.range.end <= range.start);
            for h in spans[i..].iter().take_while(|h| h.range.start < range.end) {
                let lo = h.range.start.max(range.start);
                let hi = h.range.end.min(range.end);
                if lo < hi {
                    append(
                        out,
                        (start + (lo - range.start))..(start + (hi - range.start)),
                        role(h),
                    )?;
                }
            }
            Some(())
        }
        let mut out = Vec::with_capacity(self.highlights.len().min(MAX_HIGHLIGHTS));
        let mut cursor = 0;
        for (old, new) in blocks {
            if copy(&self.highlights, cursor..new.start, cursor, &mut out, |h| {
                h.kind
            })
            .is_none()
                || copy(
                    &completed.highlights,
                    old..old + new.len(),
                    new.start,
                    &mut out,
                    |h| {
                        if map.unchanged(h.range.clone()).is_some() {
                            h.kind
                        } else {
                            neutral(h.kind)
                        }
                    },
                )
                .is_none()
            {
                return;
            }
            cursor = new.end;
        }
        if copy(
            &self.highlights,
            cursor..usize::MAX,
            cursor,
            &mut out,
            |h| h.kind,
        )
        .is_none()
        {
            return;
        }
        self.highlights = out;

        for error in completed.display_diagnostics() {
            if let Some(range) = map.unchanged(error.range.clone())
                && range.start < gap.end
                && gap.start < range.end
            {
                self.visual_evidence.errors.push(Diagnostic {
                    range,
                    kind: error.kind,
                    reason: error.reason.clone(),
                });
            }
        }
        self.visual_evidence
            .errors
            .sort_by_key(|e| (e.range.start, e.range.end));
        self.visual_evidence.errors.dedup();
    }

    /// Переносит только подсветку на новую версию. Семантические ошибки и адреса старой
    /// версии не становятся результатом новой проверки; виды ошибочных токенов можно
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
        self.project_colors(
            before,
            after,
            &Change::between(before, after),
            inheritable,
            provisional_kind,
            None,
        )
    }

    fn project_colors(
        &self,
        before: &str,
        after: &str,
        change: &Change,
        inheritable: impl Fn(H) -> bool,
        provisional_kind: impl Fn(H) -> H,
        elastic: Option<(H, D)>,
    ) -> Option<Self> {
        let inserted = &after[change.start..change.new_end];
        let removed = &before[change.start..change.old_end];
        // Разрешено только внутри подтверждённого токена и его диагностики.
        // Кавычки, оператор, новая строка и правки на границе рвут якорь.
        let simple = |part: &str| {
            part.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
        };
        let elastic = elastic.and_then(|(role, kind)| {
            if !simple(inserted) || !simple(removed) {
                return None;
            }
            let errors = self.display_diagnostics();
            let index = errors.partition_point(|entry| entry.range.start < change.start);
            let d = errors.get(index.checked_sub(1)?)?;
            let token = self.highlights.get(
                self.highlights
                    .partition_point(|h| h.range.end <= change.start),
            )?;
            (d.kind == kind
                && d.range.start < change.start
                && change.old_end < d.range.end
                && token.kind == role
                && token.range == d.range)
                .then_some((role, &d.range))
        });
        let display_role = |token: &Highlight<H>| {
            if change.unchanged(token.range.clone()).is_some()
                || elastic.is_some_and(|(_, range)| range == &token.range)
            {
                token.kind
            } else {
                provisional_kind(token.kind)
            }
        };
        let mut spans =
            Vec::with_capacity(self.highlights.len().saturating_add(2).min(MAX_HIGHLIGHTS));
        for token in &self.highlights {
            if token.range.start >= change.start {
                break;
            }
            append(
                &mut spans,
                token.range.start..token.range.end.min(change.start),
                display_role(token),
            )?;
        }

        if let Some((role, _)) = elastic {
            append(&mut spans, change.start..change.new_end, role)?;
        } else if !inserted.is_empty() && word_fragment(inserted) && word_fragment(removed) {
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
                display_role(token),
            )?;
        }

        Some(Self {
            highlights: spans,
            visual_evidence: VisualEvidence {
                // Это только геометрия последней проверки. Никаких AST, целей
                // перехода или заявлений, что результат актуален для нового текста.
                errors: self
                    .display_diagnostics()
                    .iter()
                    .filter_map(|diagnostic| {
                        let range = if elastic.is_some_and(|(_, range)| range == &diagnostic.range)
                        {
                            change.mapped_region(diagnostic.range.clone())?
                        } else {
                            change.unchanged(diagnostic.range.clone())?
                        };
                        if diagnostic.range.is_empty()
                            && diagnostic.range.start == change.start
                            && (change.old_end != change.start || change.new_end != change.start)
                        {
                            return None;
                        }
                        Some(Diagnostic {
                            range,
                            kind: diagnostic.kind,
                            reason: diagnostic.reason.clone(),
                        })
                    })
                    .collect(),
                sticky: self.sticky_scopes().project(
                    before,
                    after,
                    change.start,
                    change.old_end,
                    change.new_end,
                ),
                ..VisualEvidence::default()
            },
            ..Self::default()
        })
    }
}

/// Достаточное, а не необходимое условие: простой положительный
/// десятичный integer, допустимый и в TOML, без смены типа/границ токена.
fn decimal_integer(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 19
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text.len() == 1 || !text.starts_with('0'))
        && text.parse::<i64>().is_ok()
}

impl<H: Copy + Eq, D: Copy + Eq> Analysis<H, D> {
    /// Диагностические отметки переносятся только как визуальные диапазоны.
    /// Скобки и роли чисел отдельно требуют сертификата грамматически нейтральной
    /// правки. После опасного изменения доказательство теряется, даже
    /// если следующая вставка выглядит как цифра по старому цвету.
    pub fn project_highlights_with_visuals(
        &self,
        before: &str,
        after: &str,
        inheritable: impl Fn(H) -> bool,
        provisional_kind: impl Fn(H) -> H,
        number: H,
        elastic: Option<(H, D)>,
    ) -> Option<Self> {
        if before.len() > MAX_SOURCE_BYTES || after.len() > MAX_SOURCE_BYTES {
            return None;
        }
        let change = Change::between(before, after);
        let mut projected = self.project_colors(
            before,
            after,
            &change,
            inheritable,
            provisional_kind,
            elastic,
        )?;
        let neutral = self.neutral_edit(before, after, &change, number);
        let general = self.structure.has_nodes() || self.visual_evidence.certified;
        // Индекс ролей числа независим от полного дерева: например, большой
        // YAML может иметь доказанные скаляры, но выйти за лимит выделения.
        // При нейтральной правке доказанного числа переносим только их, не
        // объявляя полноценный сертификат скобок или диагностики.
        let numeric = self
            .visual_evidence
            .numbers
            .iter()
            .skip(
                self.visual_evidence
                    .numbers
                    .partition_point(|r| (r.end as usize) < change.start),
            )
            .take_while(|r| r.start as usize <= change.start)
            .any(|r| {
                let range = r.start as usize..r.end as usize;
                change.inside(&range)
                    && decimal_integer(&before[range.clone()])
                    && change
                        .mapped_region(range)
                        .is_some_and(|r| decimal_integer(&after[r]))
            });
        if neutral && (general || numeric) {
            projected.visual_evidence.numbers = self
                .visual_evidence
                .numbers
                .iter()
                .filter_map(|range| {
                    let mapped = change.mapped_region(range.start as usize..range.end as usize)?;
                    Some(mapped.start as u32..mapped.end as u32)
                })
                .collect();
        }
        if !general || !neutral {
            return Some(projected);
        }

        let Some(braces) = self.braces.project(&change) else {
            return Some(projected);
        };
        projected.braces = braces;
        projected.visual_evidence.certified = true;
        projected.visual_evidence.strings = self
            .visual_evidence
            .strings
            .iter()
            .filter_map(|range| {
                let mapped = change.mapped_region(range.start as usize..range.end as usize)?;
                Some(mapped.start as u32..mapped.end as u32)
            })
            .collect();

        Some(projected)
    }

    fn neutral_edit(&self, before: &str, after: &str, change: &Change, number: H) -> bool {
        let start = self
            .highlights
            .partition_point(|token| token.range.end < change.start);
        if self.highlights[start..]
            .iter()
            .take_while(|token| token.range.start <= change.start)
            .any(|token| {
                token.kind == number
                    && change.inside(&token.range)
                    && decimal_integer(&before[token.range.clone()])
                    && change
                        .mapped_region(token.range.clone())
                        .is_some_and(|range| decimal_integer(&after[range]))
            })
        {
            return true;
        }
        // Эти диапазоны получены не из цвета String (в TOML так окрашен
        // и ключ), а из настоящих узлов string-value полного дерева.
        // Кавычки и escape не участвуют; вставка/удаление только обычных
        // символов, в том числе UTF-8. Свидетельство переносится далее лишь
        // пока все принятые правки остаются нейтральными.
        let strings = &self.visual_evidence.strings;
        let index = strings.partition_point(|range| range.end as usize <= change.start);
        strings.get(index).is_some_and(|range| {
            (range.start as usize) < change.start
                && change.old_end < range.end as usize
                && word_fragment(&before[change.start..change.old_end])
                && word_fragment(&after[change.start..change.new_end])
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
                reason: None,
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
        assert_eq!(
            projected.highlights, analysis.highlights,
            "unchanged styles must not flicker"
        );
    }
}
