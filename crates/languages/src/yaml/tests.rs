use super::*;

fn matches(source: &str, analysis: &YamlAnalysis, kind: YamlHighlightKind, value: &str) -> bool {
    analysis
        .highlights
        .iter()
        .any(|span| span.kind == kind && &source[span.range.clone()] == value)
}

fn assert_ranges(source: &str, analysis: &YamlAnalysis) {
    for span in &analysis.highlights {
        assert!(!span.range.is_empty());
        assert!(source.get(span.range.clone()).is_some());
    }
    for pair in analysis.highlights.windows(2) {
        assert!(pair[0].range.end <= pair[1].range.start);
    }
    for diagnostic in &analysis.diagnostics {
        assert!(source.get(diagnostic.range.clone()).is_some());
    }
}

#[test]
fn uses_real_tree_sitter_tokens_across_rows() {
    use YamlHighlightKind::*;

    let source = concat!(
        "---\r\n",
        "# комментарий\r\n",
        "\"ключ\": &origin {name: 'Огонь 🚀 # строка', count: 42, enabled: true, extra: null}\r\n",
        "copy: *origin\r\n",
        "custom: !example 1.5\r\n",
        "message: |\r\n  текст с # не комментарием\r\n  и : двоеточием\r\n",
        "---\r\n",
        "- ok\r\n",
    );
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    for (kind, token) in [
        (Key, "\"ключ\""),
        (Key, "count"),
        (Quoted, "'Огонь 🚀 # строка'"),
        (Number, "42"),
        (Number, "1.5"),
        (Plain, "true"),
        (Plain, "null"),
        (Comment, "# комментарий"),
        (Anchor, "origin"),
        (Alias, "origin"),
        (Tag, "!example"),
    ] {
        assert!(matches(source, &analysis, kind, token), "{kind:?} {token}");
    }
    assert!(analysis.highlights.iter().any(|span| {
        span.kind == Plain
            && source[span.range.clone()].contains("текст с # не комментарием")
            && source[span.range.clone()].contains("и : двоеточием")
    }));
}

#[test]
fn duplicate_canonical_keys_in_nested_mapping_are_marked() {
    let source = "описание: 🚀\r\nparent:\r\n  0xB: first\r\n  11: second\r\n";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert_eq!(analysis.diagnostics.len(), 1);
    let diagnostic = &analysis.diagnostics[0];
    assert_eq!(diagnostic.kind, YamlDiagnosticKind::DuplicateKey);
    assert_eq!(diagnostic.range.start, source.find("11:").unwrap());

    let source = "left: {k: 1}\nright: {k: 2}\n---\nleft: {k: 3}\n";
    assert!(analyze(source).diagnostics.is_empty());
}

#[test]
fn syntax_diagnostic_covers_original_unicode_source() {
    let source = "🔧: пример\r\nдругой: @здесь\r\n";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert_eq!(analysis.diagnostics.len(), 1);
    assert_eq!(analysis.diagnostics[0].kind, YamlDiagnosticKind::Syntax);
    assert_eq!(
        analysis.diagnostics[0].range.start,
        source.find('@').unwrap()
    );
    assert!(matches(source, &analysis, YamlHighlightKind::Key, "🔧"));
}

#[test]
fn incomplete_flow_sequence_marks_eof_without_panicking() {
    let source = "options: [один, два";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert_eq!(analysis.diagnostics.len(), 1);
    assert_eq!(analysis.diagnostics[0].kind, YamlDiagnosticKind::Syntax);
    assert!(analysis.diagnostics[0].range.start > source.find(',').unwrap());
}

#[test]
fn bom_and_empty_documents_are_valid() {
    for source in ["", "# пусто\n", "---\n...\n---\n", "\u{feff}текст: ✓\r\n"] {
        let analysis = analyze(source);
        assert!(
            analysis.diagnostics.is_empty(),
            "{source:?}: {:?}",
            analysis.diagnostics
        );
        assert_ranges(source, &analysis);
    }
}

#[test]
fn undefined_alias_is_distinct_from_malformed_yaml() {
    let source = "anchor: &valid значения\nref: *valid\n---\nref: *valid\n";
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert_eq!(analysis.diagnostics.len(), 1);
    assert_eq!(
        analysis.diagnostics[0].kind,
        YamlDiagnosticKind::UnknownAlias
    );
    assert_eq!(
        analysis.diagnostics[0].range.start,
        source.rfind("*valid").unwrap()
    );
}

#[test]
fn explicit_tags_do_not_apply_application_schema_or_load_files() {
    let source = concat!(
        "подсказка: !include missing.yml\r\n",
        "bool: !!bool TRUE\r\n",
        "octal: !!int 0o77\r\n",
        "hexadecimal: !!int 0xFF\r\n",
        "null: !!null Null\r\n",
    );
    let analysis = analyze(source);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    assert_ranges(source, &analysis);
}

#[test]
fn deep_input_and_cyclic_aliases_are_limited() {
    for source in [
        format!("nested: {}0{}", "[".repeat(128), "]".repeat(128)),
        "self: &self [*self]".into(),
    ] {
        let analysis = analyze(&source);
        assert_ranges(&source, &analysis);
        assert!(
            analysis
                .diagnostics
                .iter()
                .any(|d| d.kind == YamlDiagnosticKind::ResourceLimit)
        );
    }
}

#[test]
fn avoids_expansion_of_exponentially_nested_aliases() {
    use std::fmt::Write as _;

    let mut source = "k0: &ref0 [0]\n".to_owned();
    for index in 1..16 {
        let alias = format!("*ref{}, ", index - 1);
        writeln!(source, "k{index}: &ref{index} [{}0]", alias.repeat(12)).unwrap();
    }
    let analysis = analyze(&source);
    assert!(
        analysis
            .diagnostics
            .iter()
            .any(|d| d.kind == YamlDiagnosticKind::ResourceLimit)
    );
    assert_ranges(&source, &analysis);
}

#[test]
fn accounts_for_copied_string_data_and_anchors_in_complex_keys() {
    let repeat = "🚀".repeat(16_384);
    let alias = "*big, ".repeat(512);
    let source = format!("source: &big \"{repeat}\"\n? [{alias}0]\n: value\n");
    let analysis = analyze(&source);
    assert!(
        analysis
            .diagnostics
            .iter()
            .any(|d| d.kind == YamlDiagnosticKind::ResourceLimit)
    );
    assert_ranges(&source, &analysis);
}

#[test]
fn byte_limit_is_not_a_syntax_error() {
    let analysis = analyze(&"#".repeat(MAX_SOURCE_BYTES + 1));
    assert!(analysis.highlights.is_empty());
    assert_eq!(analysis.diagnostics.len(), 1);
    assert_eq!(
        analysis.diagnostics[0].kind,
        YamlDiagnosticKind::ResourceLimit
    );
}

#[test]
fn matches_installed_idea_yaml_lexer_on_islands_dark_fixture() {
    // Собственный синтетический fixture прогнан через настоящий
    // YAMLSyntaxHighlighter установленного IDEA IU-262.10315.125.
    // Gold содержит только отличающиеся от TEXT роли, не скопированный лексер.
    let source = include_str!("fixtures/idea-islands.yml");
    let expected = include_str!("fixtures/idea-islands.colors");
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut expected_colors = vec!["text"; source.len()];
    for line in expected.lines().filter(|line| !line.starts_with('#')) {
        let mut fields = line.split_whitespace();
        let start = fields.next().unwrap().parse::<usize>().unwrap();
        let end = fields.next().unwrap().parse::<usize>().unwrap();
        let role = fields.next().unwrap();
        expected_colors[start..end].fill(role);
    }
    // Эталон IDEA сохраняется без изменения. Явное правило проекта
    // переопределяет только цельные числовые значения, не числовые ключи,
    // строковые теги, кавычки, даты или многострочный текст.
    for (context, number) in [
        ("number: 25565", "25565"),
        ("float: 1.50", "1.50"),
        ("port: 25565", "25565"),
        ("- 42", "42"),
    ] {
        let start = source.find(context).unwrap() + context.find(number).unwrap();
        assert!(
            expected_colors[start..start + number.len()]
                .iter()
                .all(|role| *role == "text")
        );
        expected_colors[start..start + number.len()].fill("number");
    }
    let mut actual_colors = vec!["text"; source.len()];
    for span in analysis.highlights {
        let role = match span.kind {
            YamlHighlightKind::Key => "key",
            YamlHighlightKind::Quoted => "quoted",
            YamlHighlightKind::Number => "number",
            YamlHighlightKind::Plain | YamlHighlightKind::Punctuation => "text",
            YamlHighlightKind::Comment => "comment",
            YamlHighlightKind::Tag | YamlHighlightKind::Anchor | YamlHighlightKind::Alias => {
                "reference"
            }
        };
        actual_colors[span.range].fill(role);
    }
    let differences: Vec<_> = source
        .char_indices()
        .filter_map(|(byte, ch)| {
            (!ch.is_whitespace() && expected_colors[byte] != actual_colors[byte]).then_some((
                byte,
                ch,
                expected_colors[byte],
                actual_colors[byte],
            ))
        })
        .collect();
    assert!(differences.is_empty(), "{differences:?}");
}

#[test]
fn signed_numbers_are_full_tokens_but_keys_and_quoted_values_are_not_numbers() {
    use YamlHighlightKind::*;
    let source = concat!(
        "Cooldown: -1\n",
        "positive: +42\n",
        "fraction: -12.5\n",
        "exponent: -1.2e-3\n",
        "exponent2: +2E+8\n",
        "quoted: \"-1\"\n",
        "single: '-1'\n",
        "-17: numeric key\n",
        "\"-18\": text key\n",
        "explicit: !!str 1234\n",
        "date: 2026-12-24\n",
        "version: 1.2.3\n",
        "duration: 500ms\n",
        "sequence: [-2, 0xFF, 0o17]\n",
    );
    let analysis = analyze(source);
    assert_ranges(source, &analysis);
    for value in [
        "-1", "+42", "-12.5", "-1.2e-3", "+2E+8", "-2", "0xFF", "0o17",
    ] {
        assert!(matches(source, &analysis, Number, value), "{value}");
    }
    for value in ["\"-1\"", "'-1'"] {
        assert!(matches(source, &analysis, Quoted, value), "{value}");
    }
    for key in ["-17", "\"-18\""] {
        assert!(matches(source, &analysis, Key, key), "{key}");
        assert!(!matches(source, &analysis, Number, key));
    }
    for text in ["1234", "2026-12-24", "1.2.3", "500ms"] {
        assert!(matches(source, &analysis, Plain, text), "{text}");
    }
}

#[test]
fn isolated_dash_in_mapping_value_reports_exact_marker_and_context() {
    use crate::syntax::DiagnosticReason;
    let reason = Some(DiagnosticReason::Yaml(
        YamlDiagnosticReason::BlockSequenceEntryNotAllowed,
    ));
    for source in [
        "chunks:\n  fixed-chunk-inhabited-time: -",
        "chunks:\n  fixed-chunk-inhabited-time: -\n  another: 1\n",
        "описание: 🚀\r\nchunks:\r\n  fixed-chunk-inhabited-time: -\r\n",
    ] {
        let analysis = analyze(source);
        assert_ranges(source, &analysis);
        assert_eq!(analysis.diagnostics.len(), 1, "{source:?}");
        let diagnostic = &analysis.diagnostics[0];
        let dash = source.find(": -").unwrap() + 2;
        assert_eq!(diagnostic.kind, YamlDiagnosticKind::Syntax);
        assert_eq!(diagnostic.reason, reason);
        assert_eq!(diagnostic.range, dash..dash + 1);
    }
    // YAML не требует числового значения именно для этого ключа.
    // Кавычки и корректный отступ означают другие допустимые значения.
    for source in [
        "chunks:\n  fixed-chunk-inhabited-time: -1\n",
        "chunks:\n  fixed-chunk-inhabited-time: '-'\n",
        "chunks:\n  fixed-chunk-inhabited-time:\n    -\n",
    ] {
        assert!(analyze(source).diagnostics.is_empty(), "{source:?}");
    }
}

#[test]
fn yaml_reasons_distinguish_real_saphyr_failures_and_manual_guard() {
    use crate::syntax::DiagnosticReason;
    use YamlDiagnosticReason::*;
    for (source, reason) in [
        ("key: [1, 2", FlowSequenceSeparator),
        ("key: {a: 1, b: 2", FlowMappingSeparator),
        ("ключ: @here", ReservedCharacter),
        ("x: \"bad\\q\"", UnknownEscape),
        ("x: \"unclosed", UnterminatedQuotedScalar),
        ("x: |\n\tbad\n", TabNotAllowed),
        ("a: 1\nbad key\nb: 2\n", ExpectedKeyColon),
        ("a:\n  b: 1\n c: 2\n", ExpectedMappingKey),
        ("x: a: b\n", MappingValueNotAllowed),
        ("value: \0", NullCharacter),
    ] {
        let analysis = analyze(source);
        assert_ranges(source, &analysis);
        assert_eq!(analysis.diagnostics.len(), 1, "{source:?}");
        assert_eq!(analysis.diagnostics[0].kind, YamlDiagnosticKind::Syntax);
        assert_eq!(
            analysis.diagnostics[0].reason,
            Some(DiagnosticReason::Yaml(reason)),
            "{source:?}"
        );
    }
    assert_eq!(
        YamlDiagnosticReason::from_scan_info("unrecognized upstream error"),
        None
    );
    assert_eq!(
        YamlDiagnosticReason::from_scan_info("unexpected character: \x60x'"),
        None
    );
}

#[cfg(test)]
mod required_fields {
    use super::*;
    use crate::syntax::DiagnosticReason;
    use msstudio_extensions::{Manifest, Reason};

    fn manifest(rules: serde_json::Value) -> Manifest {
        Manifest::parse(
            &serde_json::to_vec(&serde_json::json!({
                "api_version": 1,
                "id": "example.required",
                "file": ["plugins", "Example", "config.yml"],
                "rules": rules,
            }))
            .unwrap(),
        )
        .unwrap()
    }

    fn sample() -> Manifest {
        manifest(serde_json::json!([
            {"path":["items"], "constraint":{"type":"mapping"}},
            {"path":["items","*"], "constraint":{"type":"mapping"}},
            {"path":["items","*","attributes"], "constraint":{"type":"mapping"}},
            {"path":["items","*","attributes","damage"], "required":true, "constraint":{"type":"number","min":0,"max":100}},
            {"path":["items","*","attributes","enabled"], "required":true, "constraint":{"type":"boolean"}},
            {"path":["items","*","attributes","detail"], "constraint":{"type":"mapping"}},
            {"path":["items","*","attributes","detail","label"], "required":true, "constraint":{"type":"string"}}
        ]))
    }

    fn missing<'a>(diagnostic: &'a YamlDiagnostic) -> Option<&'a str> {
        match &diagnostic.reason {
            Some(DiagnosticReason::Extension(Reason::MissingRequired { path })) => {
                Some(path.as_ref())
            }
            _ => None,
        }
    }

    #[test]
    fn required_only_under_actual_optional_sections_including_empty_mapping_and_null() {
        let manifest = sample();
        for source in [
            "items:\n",
            "items: {}\n",
            "items: {STONE: {}}\n",
            "items: {STONE: {attributes: {damage: 2, enabled: true}}}\n",
        ] {
            let analysis = analyze_with_extension(source, Some(&manifest));
            assert!(
                analysis.diagnostics.is_empty(),
                "{source}: {:?}",
                analysis.diagnostics
            );
        }
        let source = concat!(
            "# начало 🚀\n",
            "items:\n",
            "  STONE:\n",
            "    attributes:\n",
            "      enabled: true\n",
            "  'iron.тест':\n",
            "    attributes: {}\n",
            "  GOLD:\n",
            "    attributes:\n",
            "  COPPER:\n",
            "    attributes: not_a_mapping\n",
            "  DIRT:\n",
            "    attributes: {damage: null, enabled: false, detail: {}}\n",
        );
        let analysis = analyze_with_extension(source, Some(&manifest));
        let missing: Vec<_> = analysis
            .diagnostics
            .iter()
            .filter_map(|diagnostic| {
                missing(diagnostic).map(|path| (path, &source[diagnostic.range.clone()]))
            })
            .collect();
        assert_eq!(
            missing,
            [
                ("items.STONE.attributes.damage", "attributes"),
                ("items[\"iron.тест\"].attributes.damage", "attributes"),
                ("items[\"iron.тест\"].attributes.enabled", "attributes"),
                ("items.GOLD.attributes.damage", "attributes"),
                ("items.GOLD.attributes.enabled", "attributes"),
                ("items.DIRT.attributes.detail.label", "detail"),
            ]
        );
        assert_eq!(analysis.diagnostics.len(), missing.len() + 2);
        assert!(analysis.diagnostics.iter().any(|d| d.reason
            == Some(DiagnosticReason::Extension(Reason::Mapping))
            && &source[d.range.clone()] == "not_a_mapping"));
        assert!(analysis.diagnostics.iter().any(|d| d.reason
            == Some(DiagnosticReason::Extension(Reason::Number))
            && &source[d.range.clone()] == "null"));
        assert_ranges(source, &analysis);
    }

    #[test]
    fn absent_required_parent_reports_only_it_and_empty_root_anchors_at_end() {
        let manifest = manifest(serde_json::json!([
            {"path":["root"], "required":true, "constraint":{"type":"mapping"}},
            {"path":["root","child"], "required":true, "constraint":{"type":"boolean"}}
        ]));
        for source in ["", "# comment 🚀\n", "--- # empty\n"] {
            let analysis = analyze_with_extension(source, Some(&manifest));
            assert_eq!(
                analysis.diagnostics.len(),
                1,
                "{source:?}: {:?}",
                analysis.diagnostics
            );
            let finding = &analysis.diagnostics[0];
            assert_eq!(missing(finding), Some("root"));
            assert_eq!(finding.range, source.len()..source.len());
        }
        let source = "other: true\n";
        let analysis = analyze_with_extension(source, Some(&manifest));
        assert_eq!(analysis.diagnostics.len(), 1);
        assert_eq!(missing(&analysis.diagnostics[0]), Some("root"));
        assert_eq!(&source[analysis.diagnostics[0].range.clone()], "other");
        for source in ["null\n", "[]\n", "regular_scalar\n"] {
            let analysis = analyze_with_extension(source, Some(&manifest));
            assert!(
                !analysis.diagnostics.iter().any(|d| missing(d).is_some()),
                "{source}: {:?}",
                analysis.diagnostics
            );
        }
    }

    #[test]
    fn malformed_or_unsupported_yaml_never_invents_missing_fields() {
        let manifest = sample();
        for source in [
            "items: {STONE: {attributes: [}\n",
            "items: {STONE: {attributes: {enabled: true, enabled: false}}}\n",
            "items: {STONE: {attributes: &a {}}, DIRT: {attributes: *a}}\n",
            "items: {STONE: {attributes: !custom {}}}\n",
            "items: {STONE: {attributes: {}}}\n---\nitems: {GOLD: {attributes: {}}}\n",
            "items: {STONE: {attributes: {0: ambiguous}}}\n",
        ] {
            let analysis = analyze_with_extension(source, Some(&manifest));
            assert!(
                !analysis.diagnostics.iter().any(|d| missing(d).is_some()),
                "{source}: {:?}",
                analysis.diagnostics
            );
        }
    }

    #[test]
    fn exact_and_wildcard_requirement_for_same_field_deduplicate() {
        let manifest = manifest(serde_json::json!([
            {"path":["items","*","cost"], "constraint":{"type":"integer","min":1,"max":100}, "required":true},
            {"path":["items","STONE","cost"], "constraint":{"type":"integer","min":1,"max":50}, "required":true}
        ]));
        let source = "items: {STONE: {}, DIRT: {cost: 1}}\n";
        let analysis = analyze_with_extension(source, Some(&manifest));
        assert_eq!(analysis.diagnostics.len(), 1);
        assert_eq!(missing(&analysis.diagnostics[0]), Some("items.STONE.cost"));
        assert_eq!(&source[analysis.diagnostics[0].range.clone()], "STONE");
    }
}
