use super::PropertiesHighlightKind::*;
use super::*;
use crate::syntax::MAX_HIGHLIGHTS;

fn assert_ranges(source: &str, result: &PropertiesAnalysis) {
    let mut end = 0;
    for highlight in &result.highlights {
        assert!(highlight.range.start >= end);
        assert!(!highlight.range.is_empty());
        assert!(source.get(highlight.range.clone()).is_some());
        end = highlight.range.end;
    }
    let mut start = 0;
    for diagnostic in &result.diagnostics {
        assert!(diagnostic.range.start >= start);
        assert!(source.get(diagnostic.range.clone()).is_some());
        start = diagnostic.range.start;
    }
}

fn role_at(result: &PropertiesAnalysis, offset: usize) -> Option<PropertiesHighlightKind> {
    result
        .highlights
        .iter()
        .find_map(|highlight| highlight.range.contains(&offset).then_some(highlight.kind))
}

#[test]
fn exact_idea_lexer_golden() {
    for (source, colors, errors) in [
        (
            include_str!("fixtures/idea.properties"),
            include_str!("fixtures/idea.colors"),
            0,
        ),
        (
            include_str!("fixtures/invalid.properties"),
            include_str!("fixtures/invalid.colors"),
            1,
        ),
    ] {
        let result = analyze(source);
        assert_eq!(result.diagnostics.len(), errors);
        assert_ranges(source, &result);
        let mut expected = vec![None; source.len()];
        for line in colors.lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            let start: usize = fields[0].parse().unwrap();
            let end: usize = fields[1].parse().unwrap();
            let kind = match fields[2] {
                "key" => Key,
                "value" => Value,
                "comment" => Comment,
                "separator" => Separator,
                "escape" => Escape,
                "invalid_escape" => InvalidEscape,
                other => panic!("неизвестный вид токена {other}"),
            };
            expected[start..end].fill(Some(kind));
        }
        // Исходный IDEA golden остаётся прежним. По правилу проекта
        // цельные обычные числовые значения получают Number.
        for (context, number) in [
            ("server-port=25565", "25565"),
            ("spawn-protection  16", "16"),
        ] {
            if let Some(start) = source.find(context) {
                let start = start + context.find(number).unwrap();
                assert!(
                    expected[start..start + number.len()]
                        .iter()
                        .all(|role| *role == Some(Value))
                );
                expected[start..start + number.len()].fill(Some(Number));
            }
        }
        for (offset, role) in expected.into_iter().enumerate() {
            assert_eq!(role_at(&result, offset), role, "байт {offset}");
        }
    }
}

#[test]
fn separators_and_roles_follow_java_logical_keys() {
    let text = "  # comment\n\n  =anonymous\nkey : :value\nклю\\ ч\\=x : значение🚀\nkey\x0c\t =x\nbare.key\nnb\u{a0}sp=x\n";
    let result = analyze(text);
    assert!(result.diagnostics.is_empty());
    assert_ranges(text, &result);
    let tokens: Vec<_> = result
        .highlights
        .iter()
        .map(|span| (&text[span.range.clone()], span.kind))
        .collect();
    assert_eq!(
        tokens,
        [
            ("# comment", Comment),
            ("=", Separator),
            ("anonymous", Value),
            ("key", Key),
            (":", Separator),
            (":value", Value),
            ("клю", Key),
            ("\\ ", Escape),
            ("ч", Key),
            ("\\=", Escape),
            ("x", Key),
            (":", Separator),
            ("значение🚀", Value),
            ("key", Key),
            ("=", Separator),
            ("x", Value),
            ("bare.key", Key),
            ("nb\u{a0}sp", Key),
            ("=", Separator),
            ("x", Value),
        ]
    );
}

#[test]
fn continuation_keeps_logical_keys_values_and_unicode() {
    let text = "cross\\\r\n\t  key=value\\\r\n  #not-comment\\\r  !neither\nalpha=\\u12\\\r\n\x0c34\nkey\\\n :value\n";
    let result = analyze(text);
    assert_ranges(text, &result);
    assert!(result.diagnostics.is_empty());
    for (fragment, kind) in [
        ("cross", Key),
        ("key=", Key),
        ("value", Value),
        ("#not", Value),
        ("!neither", Value),
        ("\\u12", Escape),
        ("34\n", Escape),
        (":value", Separator),
    ] {
        assert_eq!(
            role_at(&result, text.find(fragment).unwrap()),
            Some(kind),
            "{fragment}"
        );
    }
    let escape = result
        .highlights
        .iter()
        .find(|span| text[span.range.clone()].contains("\\u12"))
        .unwrap();
    assert_eq!(&text[escape.range.clone()], "\\u12\\\r\n\x0c34");
}

#[test]
fn comments_never_continue_even_on_odd_slash_and_zero_length_continuation() {
    let text = "# ignored \\uBADZ\\\nvalid=1\r! ignored \\uXX\\\r\nvalid=2\n\\\n  # ignored \\uBADZ\nkey=\\\n  # literal \\uBADZ\n";
    let result = analyze(text);
    assert_ranges(text, &result);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(
        result.diagnostics[0].range,
        text.rfind("\\uBADZ").unwrap()..text.len() - 1
    );
    assert_eq!(
        role_at(&result, text.find("# ignored").unwrap()),
        Some(Comment)
    );
    assert_eq!(
        role_at(&result, text.find("# literal").unwrap()),
        Some(Value)
    );
}

#[test]
fn malformed_unicode_is_precise_while_other_escapes_are_valid() {
    let text = "ключ=\\u12\\\r\n  G🚀\nname\\u=abc\nnext=\\u0000\\uD800\\uDFFF\\U0041\\q\\🚀\\\\uZ\nlast=\\";
    let result = analyze(text);
    assert_ranges(text, &result);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(
        &text[result.diagnostics[0].range.clone()],
        "\\u12\\\r\n  G🚀"
    );
    assert!(
        result
            .highlights
            .iter()
            .any(|span| span.kind == InvalidEscape && &text[span.range.clone()] == "\\u")
    );
    assert!(
        result
            .diagnostics
            .iter()
            .all(|d| d.kind == PropertiesDiagnosticKind::InvalidUnicodeEscape)
    );
    assert_eq!(role_at(&result, text.len() - 1), Some(Escape));
}

#[test]
fn java_accepts_duplicates_and_utf8_bom_is_not_a_comment_marker() {
    // В редакторе служебный UTF-8 BOM убирается до анализа; если вызвать
    // анализатор с необработанным Reader-снимком, BOM является символом ключа.
    let text = "\u{feff}#key=x\nkey=one\nkey=two\n\\u006bey=three\n";
    let result = analyze(text);
    assert_ranges(text, &result);
    assert!(result.diagnostics.is_empty());
    assert_eq!(role_at(&result, 0), Some(Key));
}

#[test]
fn agreement_with_openjdk25_reader_corpus() {
    for line in include_str!("fixtures/jdk25.tsv").lines() {
        let mut columns = line.split('\t');
        let label = columns.next().unwrap();
        let valid = columns.next().unwrap() == "ok";
        let hex = columns.next().unwrap();
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect::<Vec<_>>();
        let text = String::from_utf8(bytes).unwrap();
        let result = analyze(&text);
        assert_ranges(&text, &result);
        assert_eq!(valid, result.diagnostics.is_empty(), "{label}: {text:?}");
        assert!(
            result
                .diagnostics
                .iter()
                .all(|d| d.kind == PropertiesDiagnosticKind::InvalidUnicodeEscape)
        );
    }
}

#[test]
fn bounded_source_and_span_budgets() {
    let oversized = "x".repeat(MAX_SOURCE_BYTES + 1);
    let many_spans = "key=value\n".repeat(MAX_HIGHLIGHTS);
    for text in [oversized, many_spans] {
        let result = analyze(&text);
        assert!(result.highlights.is_empty());
        assert_eq!(
            result.diagnostics,
            vec![PropertiesDiagnostic {
                range: 0..0,
                kind: PropertiesDiagnosticKind::ResourceLimit,
                reason: None,
            }]
        );
    }
    let malformed = "\\uQQQQ".repeat(MAX_HIGHLIGHTS + 1);
    let result = analyze(&malformed);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.highlights.len(), 1);
    assert_eq!(result.highlights[0].range, 0..malformed.len());
    let text = "x".repeat(MAX_SOURCE_BYTES);
    let result = analyze(&text);
    assert!(result.diagnostics.is_empty());
    assert_eq!(
        result.highlights,
        vec![PropertiesHighlight {
            range: 0..MAX_SOURCE_BYTES,
            kind: Key,
        }]
    );
}

#[test]
fn plain_numeric_values_include_the_full_sign_and_never_partially_color_text() {
    let source = concat!(
        "Cooldown=-1\n",
        "positive:+42\n",
        "fraction -12.5\n",
        "exponent=-1.2e-3\n",
        "exponent2=+2E+8\n",
        "-17=value\n",
        "quoted=\"-1\"\n",
        "single='-1'\n",
        "date=2026-12-24\n",
        "version=1.2.3\n",
        "duration=500ms\n",
        "escape=123\\n\n",
        "escaped=\\t456\n",
        "continued=1\\\n  2\n",
        "true=true\n",
    );
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(analysis.diagnostics.is_empty());
    let nums: Vec<_> = analysis
        .highlights
        .iter()
        .filter(|span| span.kind == Number)
        .map(|span| &source[span.range.clone()])
        .collect();
    assert_eq!(nums, ["-1", "+42", "-12.5", "-1.2e-3", "+2E+8"]);
    let key = source.find("-17=").unwrap();
    assert_eq!(role_at(&analysis, key), Some(Key));
    for text in [
        "\"-1\"",
        "'-1'",
        "2026-12-24",
        "1.2.3",
        "500ms",
        "123",
        "456",
    ] {
        assert_eq!(
            role_at(&analysis, source.find(text).unwrap()),
            Some(Value),
            "{text}"
        );
    }
}

#[test]
fn unicode_reason_distinguishes_missing_digits_and_invalid_characters() {
    use crate::syntax::DiagnosticReason;
    use PropertiesDiagnosticReason::*;
    for (source, reason) in [
        ("key=\\u", IncompleteUnicodeEscape),
        ("key=\\u12\n", IncompleteUnicodeEscape),
        ("key=\\u12\\\r\n  3", IncompleteUnicodeEscape),
        ("key=\\u12G7", NonHexDigit),
        ("key=\\u1Z", NonHexDigit),
        ("key=\\u12\\\r\n  G🚀", NonHexDigit),
        ("key=\\u🚀", NonHexDigit),
        ("key=\\u2\nother=\\uZZZZ", IncompleteUnicodeEscape),
    ] {
        let result = analyze(source);
        assert_ranges(source, &result);
        assert_eq!(result.diagnostics.len(), 1, "{source:?}");
        assert_eq!(
            result.diagnostics[0].kind,
            PropertiesDiagnosticKind::InvalidUnicodeEscape
        );
        assert_eq!(
            result.diagnostics[0].reason,
            Some(DiagnosticReason::Properties(reason)),
            "{source:?}"
        );
    }
    assert!(
        analyze("# \\u1Z\nkey=\\u12\\\r\n  34\\q\\uD800")
            .diagnostics
            .is_empty()
    );
}

#[test]
fn scalar_ranges_require_standalone_explicit_empty_and_keep_trailing_spaces() {
    for (source, expected) in [
        ("simple :  \r\n", Some("")),
        ("simple=value  \r\n", Some("value  ")),
        ("simple=value#literal", Some("value#literal")),
        ("simple  ", None),
        ("simple=\\", None),
        ("simple=\\\r\n  continued", None),
        ("simple=one\nsimple=", None),
        ("simple=one\nsim\\ple=", None),
    ] {
        let ranges = super::scalar_value_ranges(source, &["simple"]).unwrap();
        assert_eq!(
            ranges[0].as_ref().map(|range| &source[range.clone()]),
            expected
        );
    }
}
