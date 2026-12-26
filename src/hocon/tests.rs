use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct OracleCase {
    source: String,
    valid: bool,
}

#[test]
fn matches_lightbend_1_4_9_synthetic_fixture() {
    // ConfigDocumentFactory + ConfigFactory.parseString с заглушками всех
    // четырёх includer-интерфейсов; никаких include или resolve.
    let cases: Vec<OracleCase> =
        serde_json::from_str(include_str!("fixtures/lightbend-1.4.9.json")).unwrap();
    assert!(cases.len() > 50);
    for case in cases {
        let analyzed = analyze(&case.source);
        assert_eq!(
            analyzed.diagnostics.is_empty(),
            case.valid,
            "{:?} => {:?}",
            case.source,
            analyzed.diagnostics
        );
        assert_ranges(&case.source, &analyzed);
    }
}

#[test]
fn real_world_configuration_features_without_resolving_anything() {
    let source = r#"
# Minecraft synthetic fixture
server {
  host = localhost
  port: 25565
  motd = "Здравствуйте" World
  enabled = true
  inherited = ${base.server} { max = 10 }
  overrides = { max = 1 } { max = 2 }
  list = [ 1, 2 ] [3]
  list += 4
  list += ${?OPTIONAL}
  external = ${?ENVIRONMENT_LIST[]}
  metadata."name.with.dots" = null
  literal = """quoted " and \ $ # // not special
  ${not.a.reference}
  """
}
include "__msstudio_missing_fixture__.conf"
include required(file("__msstudio_missing_fixture__.conf"))
include classpath("__msstudio_missing_fixture__.conf")
include url("https://example.invalid/__msstudio_missing_fixture__.conf")
include required(url("https://example.invalid/__msstudio_missing_fixture__.conf"))
"#;
    let analyzed = analyze(source);
    assert!(
        analyzed.diagnostics.is_empty(),
        "{:?}",
        analyzed.diagnostics
    );
    assert_ranges(source, &analyzed);
}

#[test]
fn signed_numbers_remain_numbers_and_keys_remain_keys() {
    let source = r#"-1= -42
decimal = -1.25
exponent = 1e+20
positive = 25565
huge = -9999999999999999999999999999999
zero = -0
"numeric.key" = "1234"
enabled = false
duration = 5ms
"#;
    let analyzed = analyze(source);
    assert!(analyzed.diagnostics.is_empty());
    assert_role(source, &analyzed, "-1=", 0, HoconHighlightKind::Key);
    for value in [
        "-42",
        "-1.25",
        "1e+20",
        "25565",
        "-9999999999999999999999999999999",
        "-0",
        "5ms",
    ] {
        assert_role(source, &analyzed, value, 0, HoconHighlightKind::Number);
    }
    assert_role(source, &analyzed, "\"1234\"", 1, HoconHighlightKind::String);
    assert_role(source, &analyzed, "false", 0, HoconHighlightKind::Keyword);
    assert_role(source, &analyzed, "5ms", 1, HoconHighlightKind::String);
    assert_ranges(source, &analyzed);
}

#[test]
fn utf8_roles_and_lexical_escapes_have_exact_byte_ranges() {
    let source = concat!(
        "\u{feff}# комментарий\r\n",
        "сервер.\"ключ🚀\" = \"Привет🚀\\n\\uD83D\\uDE80\"\r\n",
        "ссылка = ${?другой.имя}\r\n",
        "include required(file(\"пример.conf\"))",
    );
    let analyzed = analyze(source);
    assert!(
        analyzed.diagnostics.is_empty(),
        "{:?}",
        analyzed.diagnostics
    );
    assert_role(
        source,
        &analyzed,
        "# комментарий",
        0,
        HoconHighlightKind::Comment,
    );
    assert_role(source, &analyzed, "\"ключ🚀\"", 1, HoconHighlightKind::Key);
    assert_role(source, &analyzed, "Привет🚀", 0, HoconHighlightKind::String);
    assert_role(source, &analyzed, "\\n", 0, HoconHighlightKind::Escape);
    assert_role(source, &analyzed, "\\uD83D", 0, HoconHighlightKind::Escape);
    assert_role(
        source,
        &analyzed,
        "${?другой.имя}",
        4,
        HoconHighlightKind::Substitution,
    );
    assert_role(
        source,
        &analyzed,
        "required",
        0,
        HoconHighlightKind::Include,
    );
    assert_role(
        source,
        &analyzed,
        "file(",
        4,
        HoconHighlightKind::Punctuation,
    );
    assert_ranges(source, &analyzed);
}

#[test]
fn malformed_escape_precise_and_no_false_unicode_ranges() {
    for (source, needle) in [
        (r#"ключ="🚀\q""#, r"\q"),
        (r#"ключ="🚀\u12""#, r"\u12"),
        (r#"ключ="🚀\ф""#, r"\ф"),
    ] {
        let analyzed = analyze(source);
        let start = source.find(needle).unwrap();
        assert_eq!(
            analyzed.diagnostics[0],
            HoconDiagnostic {
                range: start..start + needle.len(),
                kind: HoconDiagnosticKind::InvalidEscape,
                reason: Some(crate::syntax::DiagnosticReason::Hocon(
                    super::HoconDiagnosticReason::InvalidEscape
                )),
            }
        );
        assert_role(
            source,
            &analyzed,
            needle,
            0,
            HoconHighlightKind::InvalidEscape,
        );
        assert_ranges(source, &analyzed);
    }
}

#[test]
fn detects_malformed_structure_paths_and_definite_mixed_concatenation() {
    for invalid in [
        "a={",
        "a=[1,",
        "{a=1]}",
        "a=[1,,2]",
        "a=\n",
        "a..b=1",
        ".a=1",
        "a.=1",
        "a=${}",
        "a=${?}",
        "a=${nested.${other}}",
        "a=${foo\n}",
        "a=${?foo[ ]}",
        "a=[{b+=1}]",
        "a={} []",
        "a=42 {}",
        "a=$not_a_substitution",
        "include file(\"fixture.conf\"",
        "include required(file(\"fixture.conf\")))",
        "include required(required(\"fixture.conf\"))",
        "include url(\"missing-scheme\")",
        "include file (\"fixture.conf\")",
        "include ${path}",
        "include bareword",
        "a=@not_quoted",
        "{}\n{}",
        "a=1\r b=2",
    ] {
        let analyzed = analyze(invalid);
        assert!(!analyzed.diagnostics.is_empty(), "{invalid:?}");
        assert_ranges(invalid, &analyzed);
    }
}

#[test]
fn resource_limits_are_not_syntax_errors() {
    for source in [
        " ".repeat(MAX_SOURCE_BYTES + 1),
        format!("a={}0{}", "[".repeat(150), "]".repeat(150)),
        format!("a=[{}]", "0,".repeat(MAX_HIGHLIGHTS)),
        format!("a=\"{}\"", r"\n".repeat(MAX_HIGHLIGHTS + 1)),
    ] {
        let analyzed = analyze(&source);
        assert!(analyzed.highlights.is_empty());
        assert_eq!(
            analyzed.diagnostics,
            vec![HoconDiagnostic {
                range: 0..0,
                kind: HoconDiagnosticKind::ResourceLimit,
                reason: None,
            }]
        );
    }
}

#[test]
fn arbitrary_edits_and_recovery_never_split_utf8_or_panic() {
    // Детерминированные смеси токенов: незакрытые кавычки/массивы,
    // разделители и не-ASCII. Важнее безопасность редактора, не fuzz-оценка
    // правильности произвольного диалекта.
    let fragments = [
        "{", "}", "[", "]", "${?", "${", "=", ":", "+=", ".", ",", "\r\n", " ", "\\u", "\\", "\"",
        "\"\"\"", "🚀", "имя", "0e+1", "true", "#", "//", "(", ")",
    ];
    let mut random = 17u32;
    for _ in 0..1000 {
        let mut source = String::new();
        for _ in 0..48 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            source.push_str(fragments[random as usize % fragments.len()]);
        }
        let analyzed = analyze(&source);
        assert_ranges(&source, &analyzed);
    }
}

fn assert_role(
    source: &str,
    analyzed: &HoconAnalysis,
    text: &str,
    offset: usize,
    kind: HoconHighlightKind,
) {
    let at = source.find(text).unwrap() + offset;
    let found = analyzed
        .highlights
        .iter()
        .find(|span| span.range.contains(&at));
    assert_eq!(
        found.map(|span| span.kind),
        Some(kind),
        "{text:?} @ {at}: {found:?}"
    );
}

fn assert_ranges(source: &str, analyzed: &HoconAnalysis) {
    for span in &analyzed.highlights {
        assert!(
            !span.range.is_empty() && source.get(span.range.clone()).is_some(),
            "{span:?}"
        );
    }
    assert!(
        analyzed
            .highlights
            .windows(2)
            .all(|pair| pair[0].range.end <= pair[1].range.start)
    );
    for diag in &analyzed.diagnostics {
        assert!(source.get(diag.range.clone()).is_some(), "{diag:?}");
    }
    assert!(
        analyzed
            .diagnostics
            .windows(2)
            .all(|pair| pair[0].range.start <= pair[1].range.start)
    );
}

#[test]
fn precise_parser_branch_reasons() {
    use super::HoconDiagnosticReason as R;
    use crate::syntax::DiagnosticReason::Hocon;
    for (source, reason) in [
        ("a = ", R::ExpectedValue),
        ("a b", R::ExpectedAssignment),
        ("a { b = 1", R::UnclosedObject),
        ("a = [1", R::UnclosedArray),
        ("a..b = 1", R::EmptyPathSegment),
        ("a = \"unclosed", R::UnterminatedString),
        ("a = \"bad\\q\"", R::InvalidEscape),
        ("include file(noquote)", R::ExpectedQuotedIncludeArgument),
    ] {
        let analyzed = analyze(source);
        let first = analyzed
            .diagnostics
            .first()
            .unwrap_or_else(|| panic!("{source}"));
        assert_eq!(first.reason, Some(Hocon(reason)), "{source}");
    }
}
