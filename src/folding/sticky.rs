//! Семантические области закрепляемых строк. Храним только байтовые
//! границы и родителя, без копий текста, дерева разбора и UI-объектов.

use std::{cmp::Reverse, ops::Range, sync::Arc};

use super::MAX_FOLD_REGIONS;

const NO_PARENT: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StickyScope {
    start: u32,
    end: u32,
    parent: u32,
}

impl StickyScope {
    pub fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

#[derive(Clone, Debug, Default)]
pub struct StickyIndex(Arc<[StickyScope]>);

impl StickyIndex {
    pub fn scopes(&self) -> &[StickyScope] {
        &self.0
    }

    pub(super) fn bytes(&self) -> usize {
        size_of_val(self.0.as_ref())
    }

    /// Предки точки, начинающиеся строго раньше неё. Идём по индексам
    /// родителей, а не по всем предшествующим (в т.ч. скрытым) группам.
    pub fn ancestors_before(&self, at: usize) -> Vec<StickyScope> {
        let next = self.0.partition_point(|scope| (scope.start as usize) < at);
        let mut result = Vec::new();
        let mut parent = next.checked_sub(1);
        while let Some(i) = parent {
            let scope = self.0[i];
            if scope.end as usize > at {
                result.push(scope);
            }
            parent = (scope.parent != NO_PARENT).then_some(scope.parent as usize);
        }
        result.reverse();
        result
    }

    /// Начала маркеров строго внутри одного заданного диапазона. Срез
    /// заимствован из индекса; ни промежуточный текст, ни скрытые группы
    /// между двумя такими запросами не обходятся.
    pub fn starting_in(&self, range: Range<usize>) -> &[StickyScope] {
        let first = self
            .0
            .partition_point(|scope| (scope.start as usize) < range.start);
        let last = self
            .0
            .partition_point(|scope| (scope.start as usize) < range.end);
        &self.0[first..last.max(first)]
    }

    /// Для проверки конкретного anchor и локальных диапазонов.
    pub fn overlapping(&self, range: Range<usize>) -> Vec<StickyScope> {
        let mut result = self.ancestors_before(range.start);
        result.extend_from_slice(self.starting_in(range));
        result
    }

    pub(super) fn shift(&mut self, offset: usize) {
        let Ok(offset) = u32::try_from(offset) else {
            *self = Self::default();
            return;
        };
        if self
            .0
            .iter()
            .any(|scope| scope.end.checked_add(offset).is_none())
        {
            *self = Self::default();
            return;
        }
        for scope in Arc::make_mut(&mut self.0) {
            scope.start += offset;
            scope.end += offset;
        }
    }

    /// Временные range markers, как в IDEA. Переносим известные заголовки,
    /// пока worker разбирает изменённый текст; не создаём новых областей.
    /// Изменение строки заголовка или пересечение границы убирает маркер.
    /// Содержимое группы может меняться без исчезновения её заголовка.
    pub(crate) fn project(
        &self,
        before: &str,
        after: &str,
        start: usize,
        old_end: usize,
        new_end: usize,
    ) -> Self {
        if self.0.is_empty() || before == after {
            return self.clone();
        }
        let shift = |at: usize| new_end + (at - old_end);
        // Определяем две границы изменённых строк один раз. Не ищем
        // конец/начало каждой строки в документе для каждого из N markers.
        let first_changed_line = before[..start].rfind('\n').map_or(0, |i| i + 1);
        let last_changed_line = before[old_end..]
            .find('\n')
            .map_or(before.len(), |i| old_end + i);
        let mut builder = StickyBuilder::default();
        for scope in self.0.iter() {
            let range = scope.range();
            let mapped = if range.start > last_changed_line {
                Some(shift(range.start)..shift(range.end))
            } else if start > range.end {
                Some(range)
            } else if range.start < first_changed_line && old_end < range.end {
                Some(range.start..shift(range.end))
            } else {
                None
            };
            if let Some(mapped) = mapped {
                builder.push(mapped);
            }
        }
        builder.finish(after)
    }
}

#[derive(Default)]
pub(super) struct StickyBuilder {
    ranges: Vec<Range<usize>>,
    limited: bool,
}

impl StickyBuilder {
    pub(super) fn push(&mut self, range: Range<usize>) {
        if self.limited || range.is_empty() || range.end > u32::MAX as usize {
            return;
        }
        if self.ranges.len() == MAX_FOLD_REGIONS {
            self.limited = true;
        } else {
            self.ranges.push(range);
        }
    }

    pub(super) fn finish(mut self, source: &str) -> StickyIndex {
        if self.limited {
            return StickyIndex::default();
        }
        self.ranges.retain_mut(|range| {
            let Some(text) = source.get(range.clone()) else {
                return false;
            };
            // Некоторые грамматики включают перевод строки и отступ
            // следующего элемента. Последняя строка — последняя часть группы.
            let text = text.trim_end_matches(['\r', '\n', ' ', '\t']);
            range.end = range.start + text.len();
            !text.is_empty()
        });
        self.ranges
            .sort_unstable_by_key(|r| (r.start, Reverse(r.end)));
        self.ranges.dedup();
        let mut accepted: Vec<StickyScope> = Vec::with_capacity(self.ranges.len());
        let mut parents: Vec<usize> = Vec::new();
        for range in self.ranges {
            while parents
                .last()
                .is_some_and(|&i| accepted[i].end as usize <= range.start)
            {
                parents.pop();
            }
            if parents
                .last()
                .is_some_and(|&i| (accepted[i].end as usize) < range.end)
            {
                continue;
            }
            let parent = parents.last().map_or(NO_PARENT, |&i| i as u32);
            parents.push(accepted.len());
            accepted.push(StickyScope {
                start: range.start as u32,
                end: range.end as u32,
                parent,
            });
        }
        StickyIndex(accepted.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{hocon, json, properties, script, toml, yaml};

    fn descriptions(source: &str, index: &StickyIndex) -> Vec<String> {
        index
            .scopes()
            .iter()
            .map(|scope| {
                source[scope.range()]
                    .lines()
                    .next()
                    .unwrap()
                    .trim()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn supported_formats_prove_actual_groups_without_root_or_flat_keys() {
        let yaml = "messages:\r\n  warmup:\r\n    one: x\r\n    two: y\r\n    three: z\r\n    four: a\r\noutside: false\r\n";
        let result = yaml::analyze(yaml);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert_eq!(
            descriptions(yaml, result.sticky_scopes()),
            ["messages:", "warmup:"]
        );
        for scope in result.sticky_scopes().scopes() {
            assert!(yaml[scope.range()].ends_with("four: a"));
        }

        let json = "{\n  \"object\":\n  {\n    \"items\": [\n      1,\n      2,\n      3,\n      4\n    ]\n  }\n}";
        let result = json::analyze(json);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert_eq!(
            descriptions(json, result.sticky_scopes()),
            ["\"object\":", "\"items\": ["]
        );

        let toml = "[server]\nport=42\nhost='local'\nname='test'\nlist=[\n  1,\n  2,\n  3,\n  4,\n]\n[[nodes]]\na=1\nb=2\nc=3\nd=4\n";
        let result = toml::analyze(toml);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert_eq!(
            descriptions(toml, result.sticky_scopes()),
            ["[server]", "list=[", "[[nodes]]"]
        );

        let hocon = "server {\n  nested = [\n    1,\n    2,\n    3,\n    4\n  ]\n}\n";
        let result = hocon::analyze(hocon);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert_eq!(
            descriptions(hocon, result.sticky_scopes()),
            ["server {", "nested = ["]
        );

        assert!(
            properties::analyze("a.b=1\na.c=2\na.d=3\na.f=4\n")
                .sticky_scopes()
                .scopes()
                .is_empty()
        );
        assert!(
            script::analyze(
                "if true; then\n  echo one\n  echo two\n  echo three\nfi\n",
                script::ScriptKind::Shell
            )
            .sticky_scopes()
            .scopes()
            .is_empty()
        );
    }

    #[test]
    fn visual_markers_survive_pending_body_edit_without_certifying_new_structure() {
        let before = "root:\n  first: alpha\n  second: beta\n  third: gamma\n  fourth: delta\n";
        let original = yaml::analyze(before);
        let after = before.replace("beta", "beta123");
        let at = before.find("beta").unwrap() + 4;
        let projected = original
            .sticky_scopes()
            .project(before, &after, at, at, at + 3);
        assert_eq!(descriptions(&after, &projected), ["root:"]);
        assert_eq!(
            projected.scopes()[0].range().end,
            original.sticky_scopes().scopes()[0].range().end + 3
        );
        let renamed = before.replace("root:", "other:");
        assert!(
            original
                .sticky_scopes()
                .project(before, &renamed, 0, 4, 5)
                .scopes()
                .is_empty()
        );
    }

    #[test]
    fn indexed_query_returns_outer_then_active_siblings_and_shift_preserves_parent() {
        let source = "r:\n  a:\n    x\n  b:\n    y\n  c:\n    z\n";
        let a = source.find("a:").unwrap();
        let b = source.find("b:").unwrap();
        let c = source.find("c:").unwrap();
        let mut builder = StickyBuilder::default();
        builder.push(0..source.len());
        builder.push(a..b - 2);
        builder.push(b..c - 2);
        builder.push(c..source.len());
        let index = builder.finish(source);
        let selected = index.overlapping(b + 3..c + 1);
        assert_eq!(
            selected.iter().map(|s| s.range().start).collect::<Vec<_>>(),
            [0, b, c]
        );
        let mut shifted = index.clone();
        shifted.shift(3);
        assert_eq!(
            shifted
                .overlapping(b + 6..c + 4)
                .iter()
                .map(|s| s.range().start)
                .collect::<Vec<_>>(),
            [3, b + 3, c + 3]
        );
    }
}
