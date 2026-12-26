use super::*;

fn assert_valid(source: &str) {
    let analysis = analyze(source);
    assert!(
        analysis.diagnostics.is_empty(),
        "{source:?}: {:?}",
        analysis.diagnostics
    );
    assert_ranges(source, &analysis);
}

fn assert_ranges(source: &str, analysis: &JsonAnalysis) {
    for span in &analysis.highlights {
        assert!(!span.range.is_empty());
        assert!(source.get(span.range.clone()).is_some(), "{span:?}");
    }
    for spans in analysis.highlights.windows(2) {
        assert!(spans[0].range.end <= spans[1].range.start, "{spans:?}");
    }
    for diagnostic in &analysis.diagnostics {
        assert!(
            source.get(diagnostic.range.clone()).is_some(),
            "{diagnostic:?}"
        );
    }
}

#[test]
fn accepts_rfc8259_top_level_values_and_raw_number_precision() {
    for source in [
        "{}",
        "[]",
        "true",
        "false",
        "null",
        "\"Игрок🚀\"",
        "-0",
        "1e+4000000000000",
        "-0.123456789012345678901234567890123456789e-12345678901",
        r#"{"ключ": 1, "ключ": 2, "escaped": "\uD83D\uDE80\uDEAD", "\uD800": null}"#,
        " \t\r\n [1e+0, 0, {}, -42, -4.2E-3, false, \"Привет\"]\r\n",
    ] {
        assert_valid(source);
    }
    assert_valid(&"9".repeat(10_000));
}

#[test]
fn rejects_non_json_and_incomplete_syntax_without_accepting_tree_sitter_recovery() {
    for source in [
        "",
        " \t\r\n",
        "{bare: 1}",
        "{'single': 1}",
        "{\"a\": 1,}",
        "[1,]",
        "[1 2]",
        "{\"a\" 1}",
        "[false true]",
        "// comment\n[1]",
        "[/* comment */1]",
        "00",
        "-01",
        "1.",
        ".1",
        "+1",
        "2e+",
        "NaN",
        "Infinity",
        "-Infinity",
        "1e10.0",
        "true false",
        "[1",
        "\"literal\nnewline\"",
        "\"unescaped\u{001F}\"",
        "\"unterminated",
        r#""\uZ123""#,
        r#""\q""#,
        "\u{00a0}{}",
    ] {
        let analysis = analyze(source);
        assert_ranges(source, &analysis);
        assert_eq!(
            analysis.diagnostics.len(),
            1,
            "{source:?}: {:?}",
            analysis.diagnostics
        );
        assert!(
            matches!(
                analysis.diagnostics[0].kind,
                JsonDiagnosticKind::Syntax | JsonDiagnosticKind::InvalidEscape
            ),
            "{source:?}: {:?}",
            analysis.diagnostics
        );
    }
}

#[test]
fn diagnostic_offsets_keep_utf8_boundaries_crlf_and_eof() {
    let source = "{\r\n \"Имя🚀\": 😀\r\n}";
    let at = source.find('😀').unwrap();
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert_eq!(analysis.diagnostics[0].range, at..(at + '😀'.len_utf8()));

    let source = "[\r\n \"🚀\",\r\n";
    let analysis = analyze(source);
    assert_eq!(analysis.diagnostics[0].range, source.len()..source.len());

    let source = "false\r\n null";
    let at = source.find("null").unwrap();
    assert_eq!(analyze(source).diagnostics[0].range, at..(at + 1));
}

#[test]
fn optional_utf8_bom_is_skipped_without_shifting_highlights_or_errors() {
    let source = "\u{feff}{\"Имя\": 42}";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(analysis.diagnostics.is_empty());
    assert_eq!(analysis.highlights[0].range, 3..4);
    assert_eq!(analysis.highlights[0].kind, JsonHighlightKind::Punctuation);

    let source = "\u{feff}{\"Имя\": 🚀}";
    let at = source.find('🚀').unwrap();
    let analysis = analyze(source);
    assert_eq!(analysis.diagnostics[0].range, at..(at + '🚀'.len_utf8()));

    let source = "{\"Имя\": 42}\u{feff}";
    assert_eq!(
        analyze(source).diagnostics[0].kind,
        JsonDiagnosticKind::Syntax
    );
}

#[test]
fn escapes_have_whole_ranges_even_in_incomplete_or_invalid_strings() {
    let source = r#"{"ключ\u044f": "a\u0041b\q c\u12xZ🚀"}"#;
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    let spans: Vec<_> = analysis
        .highlights
        .iter()
        .map(|span| (&source[span.range.clone()], span.kind))
        .collect();
    assert!(spans.contains(&(r#""ключ\u044f""#, JsonHighlightKind::Key)));
    assert!(spans.contains(&(r"\u0041", JsonHighlightKind::Escape)));
    assert!(spans.contains(&(r"\q", JsonHighlightKind::InvalidEscape)));
    assert!(spans.contains(&(r"\u12xZ", JsonHighlightKind::InvalidEscape)));
    assert_eq!(
        analysis.diagnostics[0].kind,
        JsonDiagnosticKind::InvalidEscape
    );
    assert_eq!(&source[analysis.diagnostics[0].range.clone()], r"\q");

    for source in [r#""\u12""#, r#"{"ключ": "\u12"}"#] {
        let analysis = analyze(source);
        assert_eq!(
            analysis.diagnostics[0].kind,
            JsonDiagnosticKind::InvalidEscape
        );
        assert_eq!(&source[analysis.diagnostics[0].range.clone()], r"\u12");
    }

    for source in [r#""\u12🚀""#, r#""\u0""#, "\"\\", "\"\\q"] {
        let analysis = analyze(source);
        assert_ranges(source, &analysis);
        assert!(!analysis.diagnostics.is_empty());
        assert!(
            analysis
                .highlights
                .iter()
                .any(|span| span.kind == JsonHighlightKind::InvalidEscape)
        );
    }
}

#[test]
fn invalid_json_comments_and_partial_tokens_retain_lexical_colours() {
    let source = "{ // цифра [ 1 true\n \"name\": -17.25e+03, /* [ false */ \"quote\": 'single' }";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert_eq!(&source[analysis.diagnostics[0].range.clone()], "/");
    let spans: Vec<_> = analysis
        .highlights
        .iter()
        .map(|span| (&source[span.range.clone()], span.kind))
        .collect();
    assert!(spans.contains(&("// цифра [ 1 true", JsonHighlightKind::Comment)));
    assert!(spans.contains(&("/* [ false */", JsonHighlightKind::Comment)));
    assert!(spans.contains(&("-17.25e+03", JsonHighlightKind::Number)));
    assert!(spans.contains(&("'single'", JsonHighlightKind::String)));

    let source = "[01,-01]";
    let analysis = analyze(source);
    assert_eq!(analysis.diagnostics[0].kind, JsonDiagnosticKind::Syntax);
    assert!(
        analysis
            .highlights
            .iter()
            .all(|span| span.kind != JsonHighlightKind::Number)
    );

    let source = "/* unfinished";
    let analysis = analyze(source);
    assert_eq!(analysis.highlights[0].range, 0..source.len());
    assert_eq!(analysis.highlights[0].kind, JsonHighlightKind::Comment);
}

#[test]
fn distinguishes_resource_limits_from_grammar_errors() {
    let depth = lexical::MAX_NESTING;
    let within = "[".repeat(depth) + "0" + &"]".repeat(depth);
    assert_valid(&within);
    let very_deep = "[".repeat(depth + 1) + "0" + &"]".repeat(depth + 1);
    let too_large = "\"".to_owned() + &"x".repeat(MAX_SOURCE_BYTES) + "\"";
    let too_many = "[".to_owned() + &"true,".repeat(20_000) + "false]";
    for source in [very_deep, too_large, too_many] {
        assert_eq!(
            analyze(&source).diagnostics,
            [global(JsonDiagnosticKind::ResourceLimit)]
        );
    }
    let delimiters_in_string = "\"".to_owned() + &"[{".repeat(depth * 2) + "\"";
    assert_valid(&delimiters_in_string);
}

#[test]
fn lexical_roles_match_installed_intellij_islands_dark_golden() {
    let source = include_str!("fixtures/fixture.json");
    let expected = include_str!("fixtures/fixture.colors");
    let analysis = analyze(source);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    assert_ranges(source, &analysis);
    let mut actual = vec![None; source.len()];
    for span in analysis.highlights {
        actual[span.range].fill(Some(span.kind));
    }
    let mut expected_bytes = vec![None; source.len()];
    for line in expected.lines() {
        let mut fields = line.split(' ');
        let start = fields.next().unwrap().parse::<usize>().unwrap();
        let end = fields.next().unwrap().parse::<usize>().unwrap();
        let kind = match fields.next().unwrap() {
            "key" => JsonHighlightKind::Key,
            "string" => JsonHighlightKind::String,
            "number" => JsonHighlightKind::Number,
            "keyword" => JsonHighlightKind::Keyword,
            "escape" => JsonHighlightKind::Escape,
            "invalid-escape" => JsonHighlightKind::InvalidEscape,
            "punctuation" => JsonHighlightKind::Punctuation,
            "comment" => JsonHighlightKind::Comment,
            unknown => panic!("неизвестная роль в .colors: {unknown}"),
        };
        assert!(source.get(start..end).is_some());
        expected_bytes[start..end].fill(Some(kind));
    }
    for (at, ch) in source.char_indices() {
        if !ch.is_whitespace() {
            assert_eq!(actual[at], expected_bytes[at], "{at}: {ch:?}");
        }
    }
}

#[test]
fn negative_and_exponential_tokens_include_sign_but_strings_are_not_numbers() {
    use JsonHighlightKind::*;
    let source = "{\"negative\": -1, \"exponent\": -1.25e+3, \"-17\": \"-1\"}";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(analysis.diagnostics.is_empty());
    let spans: Vec<_> = analysis
        .highlights
        .iter()
        .map(|span| (&source[span.range.clone()], span.kind))
        .collect();
    assert!(spans.contains(&("-1", Number)));
    assert!(spans.contains(&("-1.25e+3", Number)));
    assert!(spans.contains(&("\"-17\"", Key)));
    assert!(spans.contains(&("\"-1\"", String)));
}

#[test]
fn parser_reason_distinguishes_grammar_tokens_and_eof() {
    use JsonDiagnosticReason::*;
    for (source, reason) in [
        (r#"{"ключ" 1}"#, ExpectedColon),
        ("[1 2]", ExpectedArraySeparator),
        (r#"{"a":1 "b":2}"#, ExpectedObjectSeparator),
        (r#"{"a":}"#, ExpectedValue),
        ("trux", ExpectedLiteral),
        ("{bare:1}", KeyMustBeString),
        ("[1", IncompleteArray),
        (r#"{"a":1"#, IncompleteObject),
        ("\"unterminated", IncompleteString),
        ("", IncompleteValue),
        ("[1, \r\n]", TrailingComma),
        (r#"{"a":1, }"#, TrailingComma),
        ("true false", TrailingCharacters),
        ("-01", InvalidNumber),
        (r#""\q""#, InvalidEscape),
        (r#""\u12""#, InvalidUnicodeEscape),
        (r#""\uZZZZ""#, InvalidUnicodeEscape),
        ("\"literal\nnewline\"", UnescapedControl),
        ("[/* comment */1]", CommentNotAllowed),
        ("{'single':1}", SingleQuotedString),
    ] {
        let analysis = analyze(source);
        assert_ranges(source, &analysis);
        assert_eq!(
            analysis.diagnostics.len(),
            1,
            "{source:?}: {:?}",
            analysis.diagnostics
        );
        assert_eq!(
            analysis.diagnostics[0].reason,
            Some(DiagnosticReason::Json(reason)),
            "{source:?}"
        );
    }
}

#[test]
fn precise_json_reasons_do_not_override_the_actual_first_error() {
    use JsonDiagnosticReason::*;
    for (source, reason) in [
        (r#"{"a":,"b":1}"#, ExpectedValue),
        (r#"{"a" "// not comment"}"#, ExpectedColon),
        (r#"{"a":1 "b":"\q"}"#, ExpectedObjectSeparator),
        (r#"[1, "\q"]"#, InvalidEscape),
    ] {
        let analysis = analyze(source);
        assert_ranges(source, &analysis);
        assert_eq!(
            analysis.diagnostics[0].reason,
            Some(DiagnosticReason::Json(reason)),
            "{source:?}"
        );
    }
    assert_valid(r#"{"a":"//not a comment", "b":"'quote'", "c":"\\q"}"#);
    assert!(limited().diagnostics[0].reason.is_none());
}
