//! Адаптирует результат SNBT-кодека к редактору без повторного разбора.
pub use msstudio_codecs::nbt::SnbtTokenKind;
use msstudio_codecs::nbt::{NbtSnbtError, SnbtAnalysis as CodecAnalysis};

use crate::{
    folding::{FoldBuilder, FoldKind, FoldLabel},
    syntax::{Analysis, Diagnostic, DiagnosticReason, Highlight, Structure},
};

pub type SnbtAnalysis = Analysis<SnbtTokenKind, SnbtDiagnosticKind>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnbtDiagnosticKind {
    Syntax,
    ResourceLimit,
}

pub fn editor_analysis(source: &str, parsed: CodecAnalysis) -> SnbtAnalysis {
    let mut result = SnbtAnalysis::default();
    let mut ranges = Vec::new();
    let mut folds = FoldBuilder::default();
    let mut stack = Vec::new();
    let mut previous = 0;
    let mut line = 0;
    // Токены исходят из одного строгого типизированного разбора. Уже
    // закрытые группы в проверенном префиксе не зависят от поздней ошибки;
    // незакрытые группы и превышение бюджета не дают сворачиваний.
    let complete = parsed.structurally_complete;
    let foldable = !parsed.resource_limited;
    result.highlights.reserve_exact(parsed.tokens.len());
    for token in parsed.tokens {
        let range = token.range();
        let kind = token.kind;
        if kind == SnbtTokenKind::Punctuation {
            line += source.as_bytes()[previous..range.start]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            previous = range.end;
            match &source.as_bytes()[range.clone()] {
                [b'{' | b'['] => stack.push((range.start, line)),
                [b'}' | b']'] => {
                    if let Some((start, open_line)) = stack.pop() {
                        let group = start..range.end;
                        Structure::record(&mut ranges, group.clone(), false);
                        if foldable && line > open_line {
                            let (kind, label) = match source.as_bytes()[start] {
                                b'{' => (FoldKind::Object, "{...}"),
                                _ => (FoldKind::Array, "[...]"),
                            };
                            // Корневой Compound тоже можно свернуть.
                            folds.push(group, kind, FoldLabel::Fixed(label));
                        }
                    }
                }
                _ => {}
            }
        } else {
            let quoted = source[range.clone()].starts_with(['"', '\'']);
            Structure::record(&mut ranges, range.clone(), quoted);
        }
        result.highlights.push(Highlight { range, kind });
    }
    result.structure = Structure::from_inspected_ranges(ranges, complete);
    result.structure.set_folds(folds.finish(source));
    result.index_braces(source, SnbtTokenKind::Punctuation);
    if let Some(error) = parsed.error {
        let (kind, range) = if error == NbtSnbtError::Limit {
            (SnbtDiagnosticKind::ResourceLimit, 0..0)
        } else {
            let at = source.floor_char_boundary(error.offset().unwrap_or(0).min(source.len()));
            let end = at + source[at..].chars().next().map_or(0, char::len_utf8);
            (SnbtDiagnosticKind::Syntax, at..end)
        };
        result.diagnostics.push(Diagnostic {
            range,
            kind,
            reason: Some(DiagnosticReason::Snbt(error)),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_codecs::nbt::analyze_snbt;

    #[test]
    fn styles_and_folds_come_from_the_same_typed_parse() {
        let source = "{\n  Parent: {\n    nums: [L; 1L, -2L],\n    name: 'Файл { пример }',\n    flag: true\n  }\n}";
        let parsed = editor_analysis(source, analyze_snbt(source));
        assert!(parsed.diagnostics.is_empty());
        for (text, kind) in [
            ("Parent", SnbtTokenKind::Key),
            ("1L", SnbtTokenKind::Number),
            ("-2L", SnbtTokenKind::Number),
            ("'Файл { пример }'", SnbtTokenKind::String),
            ("true", SnbtTokenKind::Keyword),
        ] {
            assert!(
                parsed
                    .highlights
                    .iter()
                    .any(|token| { &source[token.range.clone()] == text && token.kind == kind }),
                "{text}"
            );
        }
        let folds = parsed.folds().regions();
        assert_eq!(folds.len(), 2);
        assert_eq!(folds[0].range(), 0..source.len());
        let string_brace = source.find("{ пример").unwrap();
        assert!(parsed.adjacent_brace(string_brace).is_none());
    }

    #[test]
    fn closed_snbt_prefix_remains_foldable_before_fatal_syntax() {
        let source = "{\n  before: {\n    nested: [\n      1,\n      2\n    ]\n  },\n  broken: 'unclosed\n  after: {x: 1}\n}";
        let parsed = editor_analysis(source, analyze_snbt(source));
        assert!(!parsed.has_structure());
        assert!(!parsed.diagnostics.is_empty());
        let folds = parsed.folds().regions();
        assert_eq!(folds.len(), 2);
        assert!(
            folds
                .iter()
                .all(|region| region.range().end < source.find("broken").unwrap())
        );
        assert!(folds.iter().any(|region| region.kind == FoldKind::Object));
        assert!(folds.iter().any(|region| region.kind == FoldKind::Array));
        assert!(
            !parsed
                .highlights
                .iter()
                .any(|token| source[token.range.clone()].contains("after"))
        );
    }

    #[test]
    fn snbt_resource_limit_does_not_authorize_prefix_folds() {
        let source = "{\n  before: {\n    value: 1\n  },\n  huge: 0\n}";
        let mut codec = analyze_snbt(source);
        // Моделируем поздний лимит после первой семантической ошибки:
        // первая диагностика не заменяется, но префикс не сертифицируется.
        codec.error = Some(NbtSnbtError::InvalidNumber(0));
        codec.structurally_complete = false;
        codec.resource_limited = true;
        let parsed = editor_analysis(source, codec);
        assert!(parsed.folds().regions().is_empty());
        assert_eq!(
            parsed.diagnostics[0].reason,
            Some(DiagnosticReason::Snbt(NbtSnbtError::InvalidNumber(0)))
        );
    }

    #[test]
    fn invalid_typed_array_keeps_exact_utf8_diagnostic_and_verified_geometry() {
        let source = "{\n  'Имя😀': [I; 4, 5L],\n  neighbor: 3L\n}";
        let parsed = editor_analysis(source, analyze_snbt(source));
        let diagnostic = &parsed.diagnostics[0];
        let offset = source.find("5L").unwrap();
        assert_eq!(diagnostic.range, offset..offset + 1);
        assert_eq!(
            diagnostic.reason,
            Some(DiagnosticReason::Snbt(NbtSnbtError::MixedList(offset)))
        );
        assert_eq!(parsed.folds().regions()[0].range(), 0..source.len());
        assert!(parsed.highlights.iter().any(|token| {
            &source[token.range.clone()] == "3L" && token.kind == SnbtTokenKind::Number
        }));

        let unfinished = "{\n  'Имя😀': 'unclosed\n}";
        let parsed = editor_analysis(unfinished, analyze_snbt(unfinished));
        assert!(parsed.folds().regions().is_empty());
        assert!(!parsed.diagnostics.is_empty());
    }
}
