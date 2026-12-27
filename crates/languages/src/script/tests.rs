use super::{ScriptDiagnosticKind as D, ScriptHighlightKind as H, ScriptKind, analyze};
use crate::syntax::MAX_SOURCE_BYTES;

fn assert_ranges(source: &str, analysis: &super::ScriptAnalysis) {
    for range in analysis
        .diagnostics
        .iter()
        .map(|diagnostic| &diagnostic.range)
        .chain(analysis.highlights.iter().map(|highlight| &highlight.range))
    {
        assert!(
            source.get(range.clone()).is_some(),
            "{range:?} in {source:?}"
        );
    }
    assert!(
        analysis
            .highlights
            .windows(2)
            .all(|pair| pair[0].range.end <= pair[1].range.start)
    );
}

fn has(source: &str, analysis: &super::ScriptAnalysis, token: &str, kind: H) {
    assert!(
        source.match_indices(token).any(|(start, _)| {
            analysis.highlights.iter().any(|span| {
                span.kind == kind
                    && span.range.start <= start
                    && span.range.end >= start + token.len()
            })
        }),
        "нет {kind:?} для {token:?}: {:?}",
        analysis
            .highlights
            .iter()
            .map(|span| (span.kind, &source[span.range.clone()]))
            .collect::<Vec<_>>(),
    );
}

#[test]
fn shell_crlf_heredoc_preserves_original_offsets_and_roles() {
    let source = "\u{feff}#!/bin/bash\r\n# тест https://example.com\r\n\
                  port=25565\r\nif [[ -f \"$file\" ]]; then\r\n  printf \"42\" -12\r\nfi\r\n\
                  cat <<'END'\r\n# это строка\r\nEND\r\n";
    let result = analyze(source, ScriptKind::Shell);
    assert_ranges(source, &result);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(result.has_structure());
    has(source, &result, "# тест https://example.com", H::Comment);
    has(source, &result, "# это строка", H::String);
    has(source, &result, "25565", H::Number);
    has(source, &result, "\"42\"", H::String);
    has(source, &result, "-12", H::Number);
    has(source, &result, "$file", H::Variable);
    has(source, &result, "if", H::Keyword);
    has(source, &result, "printf", H::Command);
}

#[test]
fn shell_incomplete_commands_produce_local_diagnostics() {
    let source = "# комментарий\necho \"работает\"\nif true; then\n echo ready\n";
    let result = analyze(source, ScriptKind::Shell);
    assert_ranges(source, &result);
    assert!(result.diagnostics.iter().any(|item| item.kind == D::Syntax));
    has(source, &result, "# комментарий", H::Comment);
    has(source, &result, "echo", H::Command);
    assert!(!result.has_structure());
}

#[test]
fn batch_virtual_lf_covers_bom_crlf_and_nested_statements() {
    let source = "\u{feff}@echo off\r\nREM тест https://example.com\r\nSET \"PORT=25565\"\r\n\
                  if not exist \"%ROOT%server.jar\" (\r\n  echo ready ^& wait\r\n) else (\r\n  echo no\r\n)\r\n\
                  for %%f in (*.jar) do (\r\n  echo %%~nxf\r\n)\r\nexit /b 0";
    let result = analyze(source, ScriptKind::Batch);
    assert_ranges(source, &result);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(result.has_structure());
    has(source, &result, "REM тест https://example.com", H::Comment);
    has(source, &result, "SET", H::Keyword);
    has(source, &result, "exist", H::Keyword);
    has(source, &result, "%ROOT%", H::Variable);
    has(source, &result, "25565", H::String);
    has(source, &result, "echo", H::Command);
    has(source, &result, "^&", H::Escape);
    has(source, &result, "in", H::Keyword);
    has(source, &result, "do", H::Keyword);
    has(source, &result, "%%~nxf", H::Variable);
    has(source, &result, "0", H::Number);
}

#[test]
fn batch_error_vs_uncertainty_does_not_confuse_cmd_with_grammar() {
    for text in [
        "@echo off\r\nif exist server.jar (\r\n echo готово",
        "echo hello |",
        "if exist",
    ] {
        let result = analyze(text, ScriptKind::Batch);
        assert_ranges(text, &result);
        assert!(
            result.diagnostics.iter().any(|item| item.kind == D::Syntax),
            "{text:?}: {:?}",
            result.diagnostics
        );
    }
    let text = "if exist \"%ROOT%server.jar\" (\n echo готово";
    let result = analyze(text, ScriptKind::Batch);
    assert_ranges(text, &result);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|item| item.kind == D::Uncertain)
    );
    assert!(!result.diagnostics.iter().any(|item| item.kind == D::Syntax));
}

#[test]
fn both_grammars_preserve_size_limit_separately_from_syntax_errors() {
    let source = "x".repeat(MAX_SOURCE_BYTES + 1);
    for kind in [ScriptKind::Shell, ScriptKind::Batch] {
        let result = analyze(&source, kind);
        assert!(result.highlights.is_empty());
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(result.diagnostics[0].kind, D::ResourceLimit);
    }
}

#[test]
fn batch_keeps_quoted_carets_and_label_tail_literal() {
    let source = "set \"NAME=^&\"\n:restart description\necho ^&";
    let result = analyze(source, ScriptKind::Batch);
    assert_ranges(source, &result);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(
        result
            .highlights
            .iter()
            .any(|span| { span.kind == H::Variable && &source[span.range.clone()] == ":restart" })
    );
    assert_eq!(
        result
            .highlights
            .iter()
            .filter(|span| span.kind == H::Escape)
            .count(),
        1,
    );
    assert!(
        result.highlights.iter().any(|span| {
            span.kind == H::Escape && span.range.start == source.rfind("^&").unwrap()
        })
    );
}

#[test]
fn batch_if_dialect_gap_never_produces_a_certain_block_error() {
    let source = "if cmdextversion 1 echo (";
    let result = analyze(source, ScriptKind::Batch);
    assert_ranges(source, &result);
    assert!(!result.diagnostics.iter().any(|item| item.kind == D::Syntax));
}

#[test]
fn shell_arithmetic_brackets_do_not_create_false_unmatched_markers() {
    let source = "n=$[2+3]\n! true || false && echo ready\n";
    let result = analyze(source, ScriptKind::Shell);
    assert_ranges(source, &result);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(result.adjacent_brace(source.find(']').unwrap()).is_none());
    has(source, &result, "!", H::Keyword);
    has(source, &result, "||", H::Keyword);
    has(source, &result, "&&", H::Keyword);
}

#[test]
fn too_many_errors_keep_partial_highlighting_and_report_limit() {
    let source = ")\necho ready\n".repeat(90);
    let result = analyze(&source, ScriptKind::Shell);
    assert_ranges(&source, &result);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|item| item.kind == D::ResourceLimit)
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .filter(|item| item.kind == D::Syntax)
            .count(),
        64,
    );
    has(&source, &result, "echo", H::Command);
}

#[test]
fn dynamic_shell_command_and_quoted_batch_positional_expansion_keep_roles() {
    let source = "\"$JAVA_BIN\" -jar server.jar\n";
    let result = analyze(source, ScriptKind::Shell);
    assert_ranges(source, &result);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    has(source, &result, "$JAVA_BIN", H::Variable);
    has(source, &result, "\"", H::String);
    let source = "cd /d \"%~dp0\"\necho \"%~nx1\"";
    let result = analyze(source, ScriptKind::Batch);
    assert_ranges(source, &result);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    has(source, &result, "%~dp0", H::Variable);
    has(source, &result, "%~nx1", H::Variable);
}

#[test]
fn batch_reasons_are_proven_and_unambiguous() {
    use super::ScriptDiagnosticReason as R;
    use crate::syntax::DiagnosticReason::Script;
    for (text, reason) in [
        ("echo hi |", R::BatchUnfinishedPipe),
        ("if exist", R::BatchIncompleteIf),
        ("if exist file (", R::BatchUnclosedIfGroup),
    ] {
        let analyzed = super::analyze(text, super::ScriptKind::Batch);
        assert!(
            analyzed
                .diagnostics
                .iter()
                .any(|d| d.reason == Some(Script(reason))),
            "{text}: {:?}",
            analyzed.diagnostics
        );
    }
}
