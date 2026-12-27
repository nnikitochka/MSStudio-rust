use super::*;

fn role_at(analysis: &TomlAnalysis, offset: usize) -> Option<TomlHighlightKind> {
    let index = analysis
        .highlights
        .partition_point(|span| span.range.end <= offset);
    analysis
        .highlights
        .get(index)
        .filter(|span| span.range.contains(&offset))
        .map(|span| span.kind)
}

fn assert_ranges(source: &str, analysis: &TomlAnalysis) {
    for span in &analysis.highlights {
        assert!(!span.range.is_empty() && source.get(span.range.clone()).is_some());
    }
    for pair in analysis.highlights.windows(2) {
        assert!(pair[0].range.end <= pair[1].range.start);
    }
    for diagnostic in &analysis.diagnostics {
        assert!(source.get(diagnostic.range.clone()).is_some());
    }
}

#[test]
fn matches_idea_lexical_and_contextual_roles() {
    // Собственный синтетический fixture, отдельно проверенный lexer
    // IntelliJ IDEA 2026.2.2 + TomlHighlightingAnnotator в локальных исходниках.
    let source = include_str!("fixtures/fixture.toml");
    let expected = include_str!("fixtures/fixture.colors");
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut roles = vec![None; source.len()];
    for line in expected.lines() {
        let mut parts = line.split_whitespace();
        let start = parts.next().unwrap().parse::<usize>().unwrap();
        let end = parts.next().unwrap().parse::<usize>().unwrap();
        let kind = match parts.next().unwrap() {
            "key" => TomlHighlightKind::Key,
            "string" => TomlHighlightKind::String,
            "number" => TomlHighlightKind::Number,
            "boolean" => TomlHighlightKind::Boolean,
            "date" => TomlHighlightKind::Date,
            "comment" => TomlHighlightKind::Comment,
            "escape" => TomlHighlightKind::Escape,
            other => panic!("fixture role {other}"),
        };
        assert!(source.is_char_boundary(start) && source.is_char_boundary(end));
        roles[start..end].fill(Some(kind));
    }
    for (offset, expected) in roles.into_iter().enumerate() {
        let actual =
            role_at(&analysis, offset).filter(|kind| *kind != TomlHighlightKind::Punctuation);
        assert_eq!(actual, expected, "byte {offset}");
    }
}

fn assert_role(source: &str, analysis: &TomlAnalysis, text: &str, kind: TomlHighlightKind) {
    let start = source.find(text).unwrap();
    assert!((start..start + text.len()).all(|offset| role_at(analysis, offset) == Some(kind)));
}

#[test]
fn marks_invalid_escapes_inside_string_without_treating_literal_as_escape() {
    let source = r#"# Привет 🚀
x = "invalid \a and \u20 and \U0020"
surrogate = "\uD800"
unicode_too_big = "\U00110000"
text = 'literal \a'
"#;
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert_eq!(analysis.diagnostics[0].kind, TomlDiagnosticKind::Syntax);
    for range in ["\\a", "\\u", "\\U", "\\uD800", "\\U00110000"] {
        assert_role(source, &analysis, range, TomlHighlightKind::InvalidEscape);
    }
    assert_role(source, &analysis, "20 and ", TomlHighlightKind::String);
    assert_role(
        source,
        &analysis,
        "'literal \\a'",
        TomlHighlightKind::String,
    );
}

#[test]
fn validates_standard_toml_documents_and_preserves_input_spans() {
    let source = concat!(
        "\u{feff}title = \"Привет 🚀\"\r\n",
        "hex = 0xff\r\n",
        "datetime = 1979-05-27T07:32:00Z\r\n",
        "offset = 1979-05-27T07:32:00-03:00\r\n",
        "array = [1, \"text\", {flag = true},]\r\n",
        "[server.\"имя\"]\r\n",
        "text = '''\r\n  текст # не comment \\a\r\n'''\r\n",
        "[[players]]\r\nname = 'One'\r\n",
        "[[players]]\r\nname = 'Two'\r\n",
    );
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    assert_role(source, &analysis, "0xff", TomlHighlightKind::Number);
    assert_role(
        source,
        &analysis,
        "1979-05-27T07:32:00-03:00",
        TomlHighlightKind::Date,
    );
    assert_role(source, &analysis, "true", TomlHighlightKind::Boolean);
    assert_role(source, &analysis, "\"имя\"", TomlHighlightKind::String);
}

#[test]
fn toml_1_1_strings_and_inline_tables_use_current_strict_parser() {
    let source = "e = \"\\e and \\x41\"\ntable = {\n  text = \"тест\",\n  number = 5,\n}\n";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    assert_role(source, &analysis, "\\e", TomlHighlightKind::Escape);
    assert_role(source, &analysis, "\\x41", TomlHighlightKind::Escape);
    assert_role(source, &analysis, "\"тест\"", TomlHighlightKind::String);
    assert_role(source, &analysis, "number", TomlHighlightKind::Key);
    assert_role(source, &analysis, "5", TomlHighlightKind::Number);
}

#[test]
fn rejects_duplicate_keys_redefined_tables_and_nested_inline_duplicates() {
    for source in [
        "ы = 1\n",
        "a = 1\na = 2\n",
        "\"ключ\" = 1\r\n\"ключ\" = 2\r\n",
        "d.x = 1\nd.x = 2\n",
        "[a]\nb = 1\n[a]\nb = 2\n",
        "a = { nested = { x = 1, x = 2 } }\n",
        "[a]\nb = [1]\n[a.b]\nx = 2\n",
    ] {
        let analysis = analyze(source);
        assert_ranges(source, &analysis);
        assert_eq!(analysis.diagnostics.len(), 1, "{source:?}");
        assert!(matches!(
            analysis.diagnostics[0].kind,
            TomlDiagnosticKind::DuplicateKey | TomlDiagnosticKind::Syntax
        ));
    }
    let source = "a=1\r\na=2\r\n";
    let analysis = analyze(source);
    assert_eq!(
        analysis.diagnostics[0].kind,
        TomlDiagnosticKind::DuplicateKey
    );
    assert_eq!(
        analysis.diagnostics[0].range.start,
        source.rfind("a=2").unwrap()
    );
}

#[test]
fn malformed_and_incomplete_syntax_has_source_position_and_independent_highlight() {
    let source = "title = \"🐱\"\r\narray = [1,\r\n";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert_eq!(analysis.diagnostics[0].kind, TomlDiagnosticKind::Syntax);
    assert!(analysis.diagnostics[0].range.start >= source.find("array").unwrap());
    assert_role(source, &analysis, "title", TomlHighlightKind::Key);
    assert_role(source, &analysis, "\"🐱\"", TomlHighlightKind::String);
}

#[test]
fn token_byte_and_recursion_limits_are_not_syntax_errors() {
    for source in [
        "#".repeat(MAX_SOURCE_BYTES + 1),
        "a = 1\n".repeat(65_536),
        format!("a = {}1{}", "[".repeat(128), "]".repeat(128)),
        format!("{}x=1", "sub.".repeat(128)),
    ] {
        let analysis = analyze(&source);
        assert_ranges(&source, &analysis);
        assert!(
            analysis
                .diagnostics
                .iter()
                .any(|d| d.kind == TomlDiagnosticKind::ResourceLimit),
            "{:?}",
            analysis.diagnostics
        );
    }
}

#[test]
fn combined_dotted_key_and_inline_table_depth_is_bounded_before_constructing_model() {
    // Каждый путь и число коллекций отдельно меньше лимита toml_edit,
    // но вместе образуют глубину, опасную для рекурсивного уничтожения дерева.
    let mut source = "x = ".to_owned();
    for _ in 0..70 {
        source.push('{');
        source.push_str(&"nested.".repeat(70));
        source.push_str("x = ");
    }
    source.push('0');
    source.push_str(&"}".repeat(70));
    let analysis = analyze(&source);
    assert_eq!(
        analysis.diagnostics[0].kind,
        TomlDiagnosticKind::ResourceLimit
    );
}

#[test]
fn current_toml_1_1_optional_seconds_remain_valid_and_have_date_role() {
    let source = "local_time = 07:32\nlocal_datetime = 1979-05-27T07:32\n";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    assert_role(source, &analysis, "07:32", TomlHighlightKind::Date);
    assert_role(
        source,
        &analysis,
        "1979-05-27T07:32",
        TomlHighlightKind::Date,
    );
}

#[test]
fn signed_and_exponential_values_include_sign_but_quoted_values_stay_strings() {
    use TomlHighlightKind::*;
    let source = "negative = -1\npositive = +42\nfloat = -1.2e-3\nquoted = \"-1\"\n-17 = 'key'\n";
    let analysis = analyze(source);
    assert!(analysis.diagnostics.is_empty());
    for text in ["-1", "+42", "-1.2e-3"] {
        assert_role(source, &analysis, text, Number);
    }
    assert_role(source, &analysis, "\"-1\"", String);
    assert_role(source, &analysis, "-17", Key);
}

#[test]
fn distinguishes_confirmed_toml_error_reasons() {
    use TomlDiagnosticReason::*;
    for (source, reason) in [
        ("\"ключ\" =\n", MissingValue),
        ("x=", MissingValue),
        ("x=  ", MissingValue),
        ("x= # comment\n", MissingValue),
        ("x=\t# comment\r\n", MissingValue),
        ("x=\nother=1", MissingValue),
        ("x={a=}", MissingValue),
        ("x={a=, b=1}", MissingValue),
        ("x={a= # comment\n }", MissingValue),
        (
            "x={a= # comment then spaces  \n # second comment  \n }",
            MissingValue,
        ),
        ("a='foo=", ExpectedQuote),
        ("x={a='foo=}", UnclosedInlineTable),
        ("key\n", MissingAssignment),
        ("=1\n", MissingKey),
        ("a = [1,\n", UnclosedArray),
        ("a = {b=1\n", UnclosedInlineTable),
        ("[table\n", UnclosedTable),
        ("[[table]\n", UnclosedArrayTable),
        ("a = [\"x\" \"y\"]\n", MissingArrayComma),
        ("a = {x=\"x\" y=\"y\"}\n", MissingPairComma),
        ("a = [,1]\n", ExtraComma),
        ("a = ==2\n", UnexpectedAssignment),
        ("a = bareword\n", UnquotedString),
        ("a = \"unclosed\n", ExpectedQuote),
        ("a = \"\\q\"\n", InvalidEscape),
        ("a = \"\\u12\"\n", UnicodeEscapeDigits),
        ("a = \"\\uD800\"\n", InvalidUnicodeCodePoint),
        ("a = tru\n", InvalidBoolean),
        ("a = 2026-99-01\n", InvalidDateTime),
        ("a = 9223372036854775808\n", NumberOverflow),
        ("a = 01\n", LeadingZero),
        ("a = 1__2\n", NumericSeparator),
        ("a = -0xFF\n", SignedNonDecimal),
        ("a = 1\na.b = 2\n", DottedKeyExtension),
        ("#\u{1}\n", InvalidCommentCharacter),
    ] {
        let analysis = analyze(source);
        assert_ranges(source, &analysis);
        let parser_message = toml_edit::Document::parse(source)
            .err()
            .map(|error| error.message().to_owned());
        assert_eq!(
            analysis.diagnostics[0].kind,
            TomlDiagnosticKind::Syntax,
            "{source:?}: {parser_message:?}"
        );
        assert_eq!(
            analysis.diagnostics[0].reason,
            Some(DiagnosticReason::Toml(reason)),
            "{source:?}: {parser_message:?}"
        );
    }
}

#[test]
fn duplicate_keys_and_resource_limits_keep_specific_kinds_without_extra_reason() {
    let source = "key=1\nkey=2\n";
    let result = analyze(source);
    assert_eq!(result.diagnostics[0].kind, TomlDiagnosticKind::DuplicateKey);
    assert!(result.diagnostics[0].reason.is_none());
    assert!(global(TomlDiagnosticKind::ResourceLimit).reason.is_none());
    assert!(global(TomlDiagnosticKind::Unavailable).reason.is_none());
}
