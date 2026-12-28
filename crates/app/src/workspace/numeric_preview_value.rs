//! Визуальный диапазон десятичного числа из подтверждённого анализа.
//! Исходник, его ревизия и семантические команды не изменяются.
use std::ops::Range;

use crate::domain::{
    hocon::HoconHighlightKind as H,
    json::JsonHighlightKind as J,
    properties::PropertiesHighlightKind as P,
    toml::TomlHighlightKind as T,
    yaml::{YamlDiagnosticKind as YD, YamlHighlightKind as Y},
};

use super::{
    PreviewText, SyntaxAnalysis,
    color_preview_value::{Span, hocon_value},
};
use msstudio_languages::decimal_integer_range;

const MAX_ANCESTORS: usize = 32;

fn exact_scalar(
    range: &Range<usize>,
    ancestors: impl Iterator<Item = (Range<usize>, bool)>,
) -> bool {
    ancestors
        .take(MAX_ANCESTORS)
        .any(|(node, quoted)| !quoted && node == *range)
}

fn collect<S: Span>(
    source: &str,
    fragment: Range<usize>,
    spans: &[S],
    is_number: impl Fn(S::Kind) -> bool,
    trim_properties: bool,
    proved: impl Fn(&Range<usize>) -> bool,
    f: &mut impl FnMut(Range<usize>, Range<usize>),
) {
    let first = spans.partition_point(|span| span.range().end <= fragment.start);
    for span in spans[first..]
        .iter()
        .take_while(|span| span.range().start < fragment.end)
    {
        let whole = span.range();
        if whole.start < fragment.start || !is_number(span.kind()) {
            continue;
        }
        let Some(text) = source.get(whole.clone()) else {
            continue;
        };
        let text = if trim_properties {
            text.trim_end_matches([' ', '\t', '\x0c'])
        } else {
            text
        };
        let literal = whole.start..whole.start + text.len();
        if literal.end > fragment.end {
            continue;
        }
        let Some(integer) = decimal_integer_range(text) else {
            continue;
        };
        // Не меняем визуально ведущие нули, существующие разделители,
        // экспоненту, дробную часть или короткую целую часть.
        if integer.len() >= 4 && text.as_bytes()[integer.start] != b'0' && proved(whole) {
            f(literal, integer);
        }
    }
}

/// Обходит только подтверждённые числовые литералы, полностью лежащие
/// в исходном фрагменте. Первый диапазон — абсолютные UTF-8 байты
/// литерала, второй — относительные в нём байты цифр целой части.
/// Нет парсера, дополнительного индекса или выделений памяти на вызов.
/// При ожидающемся анализе допускается только сертифицированный перенос
/// прежней роли; произвольная лексическая проекция не доказывает число.
pub fn visit(
    document: &PreviewText,
    fragment: Range<usize>,
    mut f: impl FnMut(Range<usize>, Range<usize>),
) {
    let source = &*document.text;
    if fragment.is_empty() || source.get(fragment.clone()).is_none() {
        return;
    }
    let authoritative = document.analysis().is_some();
    match document.highlight_analysis() {
        Some(SyntaxAnalysis::Yaml(a)) if authoritative || a.certified_visual_projection() => {
            if a.diagnostics
                .iter()
                .any(|d| matches!(d.kind, YD::ResourceLimit | YD::Unavailable))
            {
                return;
            }
            collect(
                source,
                fragment,
                &a.highlights,
                |kind| kind == Y::Number,
                false,
                |range| {
                    (!authoritative || exact_scalar(range, a.selection_ranges(range.start)))
                        && !a.diagnostics.iter().any(|d| {
                            (d.range.is_empty() && range.contains(&d.range.start))
                                || (range.start < d.range.end && d.range.start < range.end)
                        })
                },
                &mut f,
            );
        }
        Some(SyntaxAnalysis::Json(a))
            if (authoritative && a.diagnostics.is_empty())
                || (!authoritative && a.certified_visual_projection()) =>
        {
            // Полный строгий serde_json-анализ подтверждает грамматику:
            // необрамлённый Number из лексера может быть только значением.
            // Tree-sitter JSON 0.24.8 ошибочно не принимает e+2, поэтому
            // требование полного CST отвергало бы корректные JSON-числа.
            collect(
                source,
                fragment,
                &a.highlights,
                |kind| kind == J::Number,
                false,
                |_| true,
                &mut f,
            );
        }
        Some(SyntaxAnalysis::Toml(a))
            if (authoritative && a.has_structure() && a.diagnostics.is_empty())
                || (!authoritative && a.certified_visual_projection()) =>
        {
            collect(
                source,
                fragment,
                &a.highlights,
                |kind| kind == T::Number,
                false,
                |range| !authoritative || exact_scalar(range, a.selection_ranges(range.start)),
                &mut f,
            );
        }
        Some(SyntaxAnalysis::Properties(a))
            if (authoritative && a.has_structure() && a.diagnostics.is_empty())
                || (!authoritative && a.certified_visual_projection()) =>
        {
            collect(
                source,
                fragment,
                &a.highlights,
                |kind| kind == P::Number,
                true,
                |range| {
                    if !authoritative {
                        return true;
                    }
                    let mut ancestors = a.selection_ranges(range.start).take(MAX_ANCESTORS);
                    // У целого значения свой точный диапазон внутри записи.
                    // Escape, продолжение строки и кусок ключа его не доказывают.
                    ancestors
                        .next()
                        .is_some_and(|(node, quoted)| !quoted && node == *range)
                        && ancestors.any(|(outer, _)| outer.start < range.start)
                },
                &mut f,
            );
        }
        Some(SyntaxAnalysis::Hocon(a))
            if (authoritative && a.has_structure() && a.diagnostics.is_empty())
                || (!authoritative && a.certified_visual_projection()) =>
        {
            collect(
                source,
                fragment,
                &a.highlights,
                |kind| kind == H::Number,
                false,
                |range| {
                    (!authoritative || exact_scalar(range, a.selection_ranges(range.start)))
                        && hocon_value(source, range, &a.highlights)
                },
                &mut f,
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, sync::Arc};

    fn document(name: &str, text: &str) -> PreviewText {
        PreviewText::for_path(text.to_owned(), Path::new(name))
    }

    fn values(doc: &PreviewText, fragment: Range<usize>) -> Vec<(&str, &str)> {
        let source = &*doc.text;
        let mut result = Vec::new();
        visit(doc, fragment, |literal, integer| {
            let raw = &source[literal];
            result.push((raw, &raw[integer]));
        });
        result
    }

    fn all(doc: &PreviewText) -> Vec<(&str, &str)> {
        values(doc, 0..doc.text.len())
    }

    #[test]
    fn full_decimal_values_have_only_integer_digits_grouped() {
        for (name, source, expected) in [
            (
                "config.yml",
                "ключ: -123456.78e+3\nvalues: [1234, +56789, .1234, 01234, 1_234, 1234ms, '1234', 0x1234, .nan]\n1234: 42\nname: !!str 1234\ndate: 2026-12-24\nversion: 1.234.5\n",
                vec![
                    ("-123456.78e+3", "123456"),
                    ("1234", "1234"),
                    ("+56789", "56789"),
                ],
            ),
            (
                "config.json",
                r#"{"id":1234,"n":-12345.25e+2,"quoted":"123456","fraction":0.1234,"small":99,"exp":1e1234,"1234":1}"#,
                vec![("1234", "1234"), ("-12345.25e+2", "12345")],
            ),
            (
                "config.toml",
                "id = +12345\nnumber = -67890.1e+2\narr = [1234, 5678]\n1234 = 42\nhex = 0x1234\noct = 0o1234\nbin = 0b1111\nseparators = 1_234\nq = '123456'\nfloat = 0.1234\nexp = 1e0012\ndate = 2026-12-24\ninf = inf\nnan = nan\n",
                vec![
                    ("+12345", "12345"),
                    ("-67890.1e+2", "67890"),
                    ("1234", "1234"),
                    ("5678", "5678"),
                ],
            ),
            (
                "config.conf",
                "id = 1234\nn = -12345.7e+2\narr = [1234, 5678]\n\"1234\" = 42\nquoted = \"123456\"\nduration = 1234ms\nconcat = 1234 5678\nversion = 1.234.5\nfile = 1234.txt\nsub = ${foo}1234\nlong_frac = 1.23456\n",
                vec![
                    ("1234", "1234"),
                    ("-12345.7e+2", "12345"),
                    ("1234", "1234"),
                    ("5678", "5678"),
                ],
            ),
            (
                "server.properties",
                "port=25565\nn : -123456.7e2   \n0000=42\nid=001234\nquoted=\"1234\"\nseparators=1_234\nescaped=\\u00311234\ncontinuation=foo\\\n  1234\nversion=1.234.5\nduration=1234ms\n",
                vec![("25565", "25565"), ("-123456.7e2", "123456")],
            ),
        ] {
            let doc = document(name, source);
            assert_eq!(all(&doc), expected, "{name}");
        }
    }

    #[test]
    fn no_grouping_inside_partial_fragments_invalid_roles_or_other_formats() {
        for (name, source) in [
            ("config.json", "{1234: 5678}"),
            (
                "config.yml",
                "1234: 42\nq: '5678'\nversion: 1234.5.6\nleading: 01234\n",
            ),
            ("config.conf", "a=1234ms\nb=1234 5678\nc=\"1234\"\n1234=42"),
            ("config.toml", "1234=42\ns=1_234\na='1234'"),
            (
                "server.properties",
                "1234=42\na=\\u00311234\nb=1_234\nc=\"1234\"",
            ),
            ("script.sh", "x=123456"),
            ("script.bat", "set x=123456"),
            ("data.snbt", "{n:123456L}"),
            ("plain.txt", "123456"),
        ] {
            assert!(all(&document(name, source)).is_empty(), "{name}: {source}");
        }
        let doc = document("config.yml", "имя: 12345\n");
        let start = doc.text.find("12345").unwrap();
        assert_eq!(values(&doc, start..start + 5), [("12345", "12345")]);
        assert!(values(&doc, start + 1..start + 5).is_empty());
        assert!(values(&doc, start..start + 4).is_empty());
        assert!(values(&doc, 1..doc.text.len()).is_empty());
    }

    #[test]
    fn neutral_number_edit_preserves_grouping_and_unsafe_edit_discards_evidence() {
        for (name, before, longer, unsafe_text, next) in [
            (
                "config.yml",
                "a: 999\nb: 5678\n",
                "a: 9999\nb: 5678\n",
                "a: '9999\nb: 5678\n",
                "a: '9999\nb: 56789\n",
            ),
            (
                "config.json",
                r#"{"a":999,"b":5678}"#,
                r#"{"a":9999,"b":5678}"#,
                r#"{"a":"9999,"b":5678}"#,
                r#"{"a":"9999,"b":56789}"#,
            ),
            (
                "config.toml",
                "a=999\nb=5678\n",
                "a=9999\nb=5678\n",
                "a='9999\nb=5678\n",
                "a='9999\nb=56789\n",
            ),
            (
                "config.conf",
                "a=999\nb=5678\n",
                "a=9999\nb=5678\n",
                "a=9999ms\nb=5678\n",
                "a=9999ms\nb=56789\n",
            ),
            (
                "server.properties",
                "a=999\nb=5678\n",
                "a=9999\nb=5678\n",
                "a=9999ms\nb=5678\n",
                "a=9999ms\nb=56789\n",
            ),
        ] {
            let original = document(name, before);
            assert_eq!(all(&original), [("5678", "5678")], "{name}");
            let expanded = original.projected_for_test(Arc::from(longer));
            assert!(expanded.analysis().is_none());
            assert_eq!(
                all(&expanded),
                [("9999", "9999"), ("5678", "5678")],
                "{name}"
            );
            let restored = expanded.projected_for_test(Arc::from(before));
            assert_eq!(all(&restored), [("5678", "5678")], "{name}");
            let unsafe_doc = expanded.projected_for_test(Arc::from(unsafe_text));
            assert!(all(&unsafe_doc).is_empty(), "{name}");
            assert!(
                all(&unsafe_doc.projected_for_test(Arc::from(next))).is_empty(),
                "{name}"
            );
        }
    }

    #[test]
    fn yaml_complex_mapping_keys_never_become_numeric_values() {
        let source = "? [1234, {inner: 5678}]\n: 9999\nvalue: 54321\nset: {2345, known: 6789}\n";
        let doc = document("config.yml", source);
        assert_eq!(
            all(&doc),
            [("9999", "9999"), ("54321", "54321"), ("6789", "6789")]
        );
        let edited = doc.projected_for_test(Arc::from(source.replace("54321", "543210")));
        assert_eq!(
            all(&edited),
            [("9999", "9999"), ("543210", "543210"), ("6789", "6789")]
        );
    }

    #[test]
    fn yaml_local_error_does_not_invalidate_independent_number() {
        // Локальное восстановление с независимыми подтверждёнными CST
        // значениями по обе стороны ошибки, а не ERROR всего документа.
        let doc = document(
            "config.yml",
            "before: 12345\nlocal:\n  one: 23456\n  bad: ['&cBad', 2\n  two: 34567\nnext: 45678\nplain: Just text\n",
        );
        assert!(doc.first_error().is_some());
        assert_eq!(
            all(&doc),
            [
                ("12345", "12345"),
                ("23456", "23456"),
                ("34567", "34567"),
                ("45678", "45678")
            ]
        );
        let unknown = document("config.yml", "valid: 12345\nbroken: [unfinished\n");
        assert!(unknown.first_error().is_some());
        assert!(all(&unknown).is_empty());
    }
}
