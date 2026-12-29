//! Безопасный диапазон одного литерального значения, не меняющий исходник.
use std::ops::Range;

use crate::domain::{
    hocon::{HoconDiagnosticKind as HD, HoconHighlightKind as H},
    json::{JsonDiagnosticKind as JD, JsonHighlightKind as J},
    properties::{PropertiesDiagnosticKind as PD, PropertiesHighlightKind as P},
    toml::{TomlDiagnosticKind as TD, TomlHighlightKind as T},
    yaml::{YamlDiagnosticKind as YD, YamlHighlightKind as Y},
};

use super::{PreviewText, SyntaxAnalysis};
pub use msstudio_languages::ListMember;
use msstudio_languages::color_preview::{
    MAX_VALUE_BYTES, is_simple_quoted as quoted, may_contain_markup,
};
pub use msstudio_languages::color_preview::{
    SourceBoundary, ValueKind, decode, decode_literal_with_offsets, decode_with_offsets,
};

#[cfg(test)]
const MAX_CONTEXT_BYTES: usize = 512;
const MAX_SPANS: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValueRange {
    pub range: Range<usize>,
    pub kind: ValueKind,
}

pub(super) trait Span {
    type Kind: Copy;
    fn range(&self) -> &Range<usize>;
    fn kind(&self) -> Self::Kind;
}

macro_rules! span {
    ($type:path, $kind:ty) => {
        impl Span for $type {
            type Kind = $kind;
            fn range(&self) -> &Range<usize> {
                &self.range
            }
            fn kind(&self) -> Self::Kind {
                self.kind
            }
        }
    };
}
span!(crate::domain::json::JsonHighlight, J);
span!(crate::domain::yaml::YamlHighlight, Y);
span!(crate::domain::toml::TomlHighlight, T);
span!(crate::domain::properties::PropertiesHighlight, P);
span!(crate::domain::hocon::HoconHighlight, H);

/// Бинарный поиск по существующим непересекающимся диапазонам; максимум
/// короткий скаляр и его ограниченные соседи, без анализа документа в UI.
fn covers<S: Span>(spans: &[S], range: &Range<usize>, valid: impl Fn(S::Kind) -> bool) -> bool {
    let index = spans.partition_point(|span| span.range().end <= range.start);
    let mut end = range.start;
    for span in spans[index..].iter().take(MAX_SPANS) {
        if span.range().start > end || !valid(span.kind()) {
            return false;
        }
        end = span.range().end;
        if end >= range.end {
            return true;
        }
    }
    false
}

fn single_line<'a>(source: &'a str, range: &Range<usize>) -> Option<&'a str> {
    if range.is_empty() || range.len() > MAX_VALUE_BYTES {
        return None;
    }
    let raw = source.get(range.clone())?;
    (!raw.contains(['\n', '\r'])).then_some(raw)
}

/// Только текущий снимок, подтвердивший границы и роль литерала.
/// Допускаются независимые доказанные значения вне локальной ошибки;
/// проекция старой подсветки разрешения на форматирование не даёт.
pub fn at(document: &PreviewText, byte: usize) -> Option<ValueRange> {
    let value = literal_at(document, byte)?;
    may_contain_markup(&document.text[value.range.clone()]).then_some(value)
}

fn literal_at(document: &PreviewText, byte: usize) -> Option<ValueRange> {
    let source = &*document.text;
    if !source.is_char_boundary(byte) || byte >= source.len() {
        return None;
    }
    let analysis = document.analysis()?;
    let make = |range: Range<usize>, kind| {
        single_line(source, &range)?;
        Some(ValueRange { range, kind })
    };
    match analysis {
        SyntaxAnalysis::Json(a) => {
            let range = a.literal_at(byte)?;
            if a.diagnostics
                .iter()
                .any(|d| matches!(d.kind, JD::ResourceLimit | JD::Unavailable))
                || !quoted(single_line(source, &range)?)
                || !covers(&a.highlights, &range, |kind| {
                    matches!(kind, J::String | J::Escape)
                })
            {
                return None;
            }
            make(range, ValueKind::Json)
        }
        SyntaxAnalysis::Toml(a) => {
            let range = a.literal_at(byte)?;
            if a.diagnostics
                .iter()
                .any(|d| matches!(d.kind, TD::ResourceLimit | TD::Unavailable))
                || !quoted(single_line(source, &range)?)
                || !covers(&a.highlights, &range, |kind| {
                    matches!(kind, T::String | T::Escape)
                })
            {
                return None;
            }
            make(range, ValueKind::Toml)
        }
        SyntaxAnalysis::Yaml(a) => {
            let spans = &a.highlights;
            let span = spans.get(spans.partition_point(|span| span.range.end <= byte))?;
            if !span.range.contains(&byte) || !matches!(span.kind, Y::Plain | Y::Quoted) {
                return None;
            }
            let range = a.literal_at(byte)?;
            if a.diagnostics
                .iter()
                .any(|d| matches!(d.kind, YD::ResourceLimit | YD::Unavailable))
            {
                return None;
            }
            if matches!(source.as_bytes().get(range.start), Some(b'|' | b'>')) {
                // Проверяем одну строку внутри доказанного блокового скаляра.
                // Индикатор, отступы и исходные переводы строк не часть проекции.
                let line = document.line_range(document.line_index(byte));
                if line.start <= range.start || line.end > range.end || span.kind != Y::Plain {
                    return None;
                }
                let row = source.get(line.clone())?;
                let body = line.end - row.trim_start_matches(' ').len()..line.end;
                if !body.contains(&byte)
                    || span.range.start > body.start
                    || span.range.end < body.end
                {
                    return None;
                }
                return make(body, ValueKind::YamlBlockRow);
            }
            if range != span.range {
                return None;
            }
            let raw = single_line(source, &range)?;
            if (span.kind == Y::Quoted && !quoted(raw))
                || (span.kind == Y::Plain
                    && (raw.starts_with(['|', '>', '%'])
                        || raw == "~"
                        || ["true", "false", "null"]
                            .iter()
                            .any(|kind| raw.eq_ignore_ascii_case(kind))))
            {
                return None;
            }
            make(range, ValueKind::Yaml)
        }
        SyntaxAnalysis::Properties(a) => {
            let range = a.literal_at(byte)?;
            if a.diagnostics.iter().any(|d| d.kind == PD::ResourceLimit)
                || !covers(&a.highlights, &range, |kind| {
                    matches!(kind, P::Value | P::Escape)
                })
            {
                return None;
            }
            make(range, ValueKind::Properties)
        }
        SyntaxAnalysis::Hocon(a) => {
            let range = a.literal_at(byte)?;
            if a.diagnostics
                .iter()
                .any(|d| matches!(d.kind, HD::ResourceLimit | HD::Unavailable))
                || !covers(&a.highlights, &range, |kind| {
                    matches!(kind, H::String | H::Escape)
                })
            {
                return None;
            }
            let raw = single_line(source, &range)?;
            if raw.starts_with('"') && !quoted(raw) {
                return None;
            }
            make(range, ValueKind::Hocon)
        }
        _ => None,
    }
}

/// Идентификатор списка принадлежит только текущему синтаксическому
/// снимку. Визуальный перенос старой строки не подтверждает её родителя.
pub fn literal_list_member(document: &PreviewText, literal: &Range<usize>) -> Option<ListMember> {
    match document.analysis()? {
        SyntaxAnalysis::Yaml(analysis) => analysis.literal_list_member(literal),
        SyntaxAnalysis::Hocon(analysis) => analysis.literal_list_member(literal),
        SyntaxAnalysis::Json(analysis) => analysis.literal_list_member(literal),
        SyntaxAnalysis::Toml(analysis) => analysis.literal_list_member(literal),
        _ => None,
    }
}

/// Границы доказанного списка нужны только для видимой группы.
pub fn literal_list_at(document: &PreviewText, byte: usize) -> Option<Range<usize>> {
    match document.analysis()? {
        SyntaxAnalysis::Yaml(analysis) => analysis.literal_list_at(byte),
        SyntaxAnalysis::Hocon(analysis) => analysis.literal_list_at(byte),
        SyntaxAnalysis::Json(analysis) => analysis.literal_list_at(byte),
        SyntaxAnalysis::Toml(analysis) => analysis.literal_list_at(byte),
        _ => None,
    }
}

/// По уже готовой подсветке перебираем только строковые токены видимой
/// строки. Отдельный шрифт применяется также к обычным строкам, не
/// только к значениям с цветовыми маркерами.
pub fn line_values(
    document: &PreviewText,
    line: Range<usize>,
    include_plain: bool,
) -> Vec<ValueRange> {
    fn collect<S: Span>(
        document: &PreviewText,
        line: Range<usize>,
        spans: &[S],
        valid: impl Fn(S::Kind) -> bool,
        include_plain: bool,
    ) -> Vec<ValueRange> {
        let start = spans.partition_point(|s| s.range().end <= line.start);
        let mut values = Vec::new();
        let mut covered = line.start;
        for span in spans[start..]
            .iter()
            .take_while(|s| s.range().start < line.end)
            .take(128)
        {
            let byte = if span.range().start < line.start {
                // Один span YAML может охватывать весь блок. На следующей строке
                // запрашиваем первый символ содержимого, а не отступ.
                let text = &document.text[line.clone()];
                line.end - text.trim_start_matches(' ').len()
            } else {
                span.range().start
            };
            if byte >= line.end || byte < covered || !valid(span.kind()) {
                continue;
            }
            let candidate = if include_plain {
                literal_at(document, byte)
            } else {
                at(document, byte)
            };
            let Some(candidate) = candidate else {
                continue;
            };
            if candidate.range.start < line.start || candidate.range.end > line.end {
                continue;
            }
            covered = candidate.range.end;
            values.push(candidate);
            if values.len() == 16 {
                break;
            }
        }
        values
    }
    match document.analysis() {
        Some(SyntaxAnalysis::Json(a)) => collect(
            document,
            line,
            &a.highlights,
            |k| matches!(k, J::String | J::Escape),
            include_plain,
        ),
        Some(SyntaxAnalysis::Yaml(a)) => collect(
            document,
            line,
            &a.highlights,
            |k| matches!(k, Y::Plain | Y::Quoted),
            include_plain,
        ),
        Some(SyntaxAnalysis::Toml(a)) => collect(
            document,
            line,
            &a.highlights,
            |k| matches!(k, T::String | T::Escape),
            include_plain,
        ),
        Some(SyntaxAnalysis::Properties(a)) => collect(
            document,
            line,
            &a.highlights,
            |k| matches!(k, P::Value | P::Escape),
            include_plain,
        ),
        Some(SyntaxAnalysis::Hocon(a)) => collect(
            document,
            line,
            &a.highlights,
            |k| matches!(k, H::String | H::Escape),
            include_plain,
        ),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, sync::Arc};

    fn doc(name: &str, text: &str) -> PreviewText {
        PreviewText::for_path(text.to_owned(), Path::new(name))
    }

    fn point(document: &PreviewText, needle: &str) -> usize {
        document
            .text
            .find(needle)
            .unwrap_or_else(|| panic!("missing {needle:?}"))
    }

    fn value(document: &PreviewText, needle: &str, raw: &str, decoded: &str) {
        let at = at(document, point(document, needle))
            .unwrap_or_else(|| panic!("missing value at {needle:?}"));
        assert_eq!(&document.text[at.range.clone()], raw);
        assert_eq!(
            decode(at.kind, &document.text[at.range]).as_deref(),
            Some(decoded)
        );
    }

    fn rejected(document: &PreviewText, needle: &str) {
        assert!(
            at(document, point(document, needle)).is_none(),
            "false candidate at {needle:?}"
        );
    }

    #[test]
    fn list_membership_uses_real_direct_siblings_in_supported_arrays() {
        let cases = [
            (
                "list.yml",
                "list: [\n  '&aFirst', 'plain',\n  '&bSecond',\n  ['&cNested'],\n  '&dLast'\n]\nother: '&eField'\n",
            ),
            (
                "list.conf",
                "list = [\n  \"&aFirst\", \"plain\",\n  \"&bSecond\",\n  [\"&cNested\"],\n  \"&dLast\"\n]\nother = \"&eField\"\n",
            ),
            (
                "list.toml",
                "list = [\n  '&aFirst', 'plain',\n  '&bSecond',\n  ['&cNested'],\n  '&dLast'\n]\nother = '&eField'\n",
            ),
            (
                "list.json",
                "{\"list\": [\n  \"&aFirst\", \"plain\",\n  \"&bSecond\",\n  [\"&cNested\"],\n  \"&dLast\"\n],\"other\": \"&eField\"}\n",
            ),
        ];
        for (path, source) in cases {
            let d = doc(path, source);
            let member = |needle| {
                let value =
                    literal_at(&d, point(&d, needle)).unwrap_or_else(|| panic!("{path}: {needle}"));
                literal_list_member(&d, &value.range)
            };
            let first = member("&aFirst").unwrap_or_else(|| panic!("{path}: first"));
            let plain = member("plain").unwrap_or_else(|| panic!("{path}: plain"));
            let second = member("&bSecond").unwrap_or_else(|| panic!("{path}: second"));
            let nested = member("&cNested").unwrap_or_else(|| panic!("{path}: nested"));
            let last = member("&dLast").unwrap_or_else(|| panic!("{path}: last"));
            assert_eq!(first.list_start, second.list_start, "{path}");
            assert_eq!(second.list_start, last.list_start, "{path}");
            assert_ne!(second.list_start, nested.list_start, "{path}");
            assert_eq!(first.next_item_start, Some(plain.item_start), "{path}");
            assert_eq!(plain.next_item_start, Some(second.item_start), "{path}");
            assert_ne!(second.next_item_start, Some(last.item_start), "{path}");
            assert_eq!(last.next_item_start, None, "{path}");
            assert!(member("&eField").is_none(), "{path}");
        }
    }

    #[test]
    fn list_membership_keeps_yaml_blocks_separate_and_rejects_stale_analysis() {
        let d = doc(
            "list.yml",
            "list:\n  - '&aFirst'\n  - '&bSecond'\n  - name: '&cField'\n  - |\n    &dBlock\n  - - '&eNested'\n    - '&fMore'\n  - '&1Last'\n",
        );
        let member = |needle| {
            let value = literal_at(&d, point(&d, needle)).unwrap();
            literal_list_member(&d, &value.range)
        };
        let first = member("&aFirst").unwrap();
        let second = member("&bSecond").unwrap();
        let nested = member("&eNested").unwrap();
        let more = member("&fMore").unwrap();
        assert_eq!(first.next_item_start, Some(second.item_start));
        assert_eq!(nested.next_item_start, Some(more.item_start));
        assert_ne!(first.list_start, nested.list_start);
        assert!(member("&cField").is_none());
        assert!(member("&dBlock").is_none());
        assert_eq!(first.list_start, member("&1Last").unwrap().list_start);
        let value = literal_at(&d, point(&d, "&aFirst")).unwrap();
        let projected = d.projected_for_test(Arc::from(d.text.replace("&aFirst", "&aOther")));
        assert!(literal_list_member(&projected, &value.range).is_none());
    }

    #[test]
    fn text_list_membership_crosses_comments_and_keeps_empty_items() {
        for (path, text) in [
            (
                "list.yml",
                "l:\n  - '&aЦвет' # inline\n  # within\n  - ''\n  - 'plain'\nother: 'stop'\n",
            ),
            (
                "list.conf",
                "l = [\n  \"&aЦвет\", # inline\n  # within\n  \"\",\n  \"plain\"\n]\nother = \"stop\"\n",
            ),
        ] {
            let d = doc(path, text);
            let member = |line| {
                let values = line_values(&d, d.line_range(line), true);
                let [value] = values.as_slice() else {
                    panic!("ожидался один литерал {path}:{line}");
                };
                literal_list_member(&d, &value.range)
            };
            let first = member(1).unwrap();
            let empty = member(3).unwrap();
            let plain = member(4).unwrap();
            assert_eq!(first.list_start, plain.list_start, "{path}");
            assert_eq!(first.next_item_start, Some(empty.item_start), "{path}");
            assert_eq!(empty.next_item_start, Some(plain.item_start), "{path}");
            assert_eq!(plain.next_item_start, None, "{path}");
            let comment = literal_list_at(&d, point(&d, "within")).unwrap();
            assert_eq!(
                comment,
                first.list_start as usize..first.list_end as usize,
                "{path}"
            );
            assert!(member(d.line_index(point(&d, "stop"))).is_none());
        }
    }

    #[test]
    fn list_membership_does_not_promote_an_unclosed_hocon_array() {
        let d = doc(
            "list.conf",
            "ready = [\"&aFirst\", \"&bSecond\"]\nunfinished = [\n  \"&cThird\",\n  \"&dFourth\",\n",
        );
        let member = |needle| {
            let value = literal_at(&d, point(&d, needle)).unwrap();
            literal_list_member(&d, &value.range)
        };
        assert_eq!(
            member("&aFirst").unwrap().next_item_start,
            Some(member("&bSecond").unwrap().item_start)
        );
        assert!(member("&cThird").is_none());
        assert!(member("&dFourth").is_none());
    }

    #[test]
    fn chosen_font_recognizes_plain_values_in_all_supported_formats() {
        let cases = [
            (
                "x.yml",
                "msg: 'plain text'\nflag: true\ncount: 42\nother: '&aHello'\n# comment\n",
            ),
            (
                "x.toml",
                "msg = 'plain text'\nflag = true\ncount = 42\nother = '&aHello'\n# comment\n",
            ),
            (
                "x.conf",
                r#"msg = "plain text"
flag = true
count = 42
other = "&aHello"
# comment
"#,
            ),
            (
                "x.json",
                r#"{"msg":"plain text","flag":true,"count":42,"other":"&aHello"}"#,
            ),
            ("x.properties", "msg=plain text\nother=&aHello\n# comment\n"),
        ];
        for (name, source) in cases {
            let d = doc(name, source);
            let all: Vec<_> = (0..d.line_count())
                .flat_map(|i| line_values(&d, d.line_range(i), true))
                .collect();
            let raw: Vec<_> = all.iter().map(|v| &source[v.range.clone()]).collect();
            assert_eq!(all.len(), 2, "{name}: {raw:?}");
            assert!(raw[0].contains("plain text"));
            assert!(raw[1].contains("&aHello"));
            let colored: Vec<_> = (0..d.line_count())
                .flat_map(|i| line_values(&d, d.line_range(i), false))
                .collect();
            assert_eq!(colored.len(), 1, "{name}");
        }
    }

    #[test]
    fn plain_font_keeps_keys_and_comment_links_unprojected() {
        let d = doc(
            "x.properties",
            "key=plain text\nurl=https://example.com/path\n# &ccomment https://example.com\n",
        );
        assert_eq!(line_values(&d, d.line_range(0), true).len(), 1);
        assert_eq!(line_values(&d, d.line_range(1), true).len(), 1);
        assert!(line_values(&d, d.line_range(2), true).is_empty());
    }
    #[test]
    fn json_values_join_split_escapes_but_exclude_keys_urls_and_literals() {
        let d = doc(
            "x.json",
            r#"{"&cKey":"literal","v":"\u0026aHi \u00a7e!","url":"https://host/path?x=3&abc=1#ff0000","plain":"<player>","literal":"\\u0026aNo","arr":["<#10aabb>ok", 42]}"#,
        );
        value(&d, "u00a7", r#""\u0026aHi \u00a7e!""#, "&aHi §e!");
        value(&d, "<#10aabb>", r#""<#10aabb>ok""#, "<#10aabb>ok");
        for needle in ["&cKey", "https://", "<player>", "u0026aNo", "42"] {
            rejected(&d, needle);
        }
        assert!(decode(ValueKind::Json, r#""\\<red>literal""#).is_none());
        assert!(decode(ValueKind::Json, r#""\u00ZZ&a""#).is_none());
    }

    #[test]
    fn yaml_values_and_sequences_exclude_explicit_and_implicit_keys() {
        let d = doc(
            "x.yml",
            "'&cKey': literal\nmsg: '&aHello'\nplain: hello <green>world\nlist:\n  - \"\\u00a7bColor\"\n# &8Comment\nurl: 'https://x/?a=b&abc=2#ff0000'\n? '&dExplicit'\n: literal\n? ['&eComplex']\n: literal\nanchor: &foo '&aAnchored'\n",
        );
        value(&d, "&aHello", "'&aHello'", "&aHello");
        value(&d, "<green>", "hello <green>world", "hello <green>world");
        value(&d, "u00a7", "\"\\u00a7bColor\"", "§bColor");
        for needle in [
            "&cKey",
            "&8Comment",
            "https://",
            "&dExplicit",
            "&eComplex",
            "&aAnchored",
        ] {
            rejected(&d, needle);
        }
        assert_eq!(
            decode(ValueKind::Yaml, "'&aIt''s ok'").as_deref(),
            Some("&aIt's ok")
        );
        assert!(decode(ValueKind::Yaml, "&foo '&a' ").is_none());
        assert!(decode(ValueKind::Yaml, "\"\\q&a\"").is_none());
    }

    #[test]
    fn yaml_block_rows_follow_proven_value_boundaries_and_keep_raw_quotes() {
        for indicator in ["|", ">", "|-", ">+", "|2-", ">-2"] {
            let source = format!(
                "notice: {indicator} # &cHeader\r\n  &6[☮]&e Радар %radar_limit%\r\n    \"&aA\\nЖ\"\r\n\r\n  plain value\r\nnext: '&bInline'\r\n# &dComment\r\n"
            );
            let d = doc("block.yml", &source);
            rejected(&d, "&cHeader");
            rejected(&d, "&dComment");
            for (row, raw) in [(1, "&6[☮]&e Радар %radar_limit%"), (2, "\"&aA\\nЖ\"")] {
                let found = line_values(&d, d.line_range(row), false);
                assert_eq!(found.len(), 1, "{indicator} row {row}: {found:?}");
                let val = &found[0];
                assert_eq!(val.kind, ValueKind::YamlBlockRow);
                assert_eq!(&source[val.range.clone()], raw);
                let decoded = decode_literal_with_offsets(val.kind, raw).unwrap();
                assert_eq!(decoded.text, raw);
                assert_eq!(decoded.interior, 0..raw.len());
                for (i, (byte, _)) in raw.char_indices().enumerate() {
                    let pos = decoded.source_at(byte).unwrap();
                    assert_eq!((usize::from(pos.byte), usize::from(pos.column)), (byte, i));
                }
            }
            assert!(line_values(&d, d.line_range(3), true).is_empty());
            assert!(line_values(&d, d.line_range(4), false).is_empty());
            assert_eq!(line_values(&d, d.line_range(4), true).len(), 1);
            value(&d, "&bInline", "'&bInline'", "&bInline");
        }
        let d = doc(
            "block.yml",
            "? |\n  &aKey\n: value\nlist:\n  - |\n    &bItem\n# &cComment\n",
        );
        rejected(&d, "&aKey");
        value(&d, "&bItem", "&bItem", "&bItem");
        rejected(&d, "&cComment");
    }

    #[test]
    fn yaml_retains_only_proven_literals_on_both_sides_of_local_recovery() {
        let cases = [
            ("bad: \"&cBad", "bad: \"&cBad\""),
            ("bad: ['&cBad', 2", "bad: ['&cBad', 2]"),
        ];
        for (invalid, fixed) in cases {
            let source = format!(
                "before: '&aBefore'\nlocal:\n  one: '&dOne'\n  {invalid}\n  two: '&eTwo'\nnext: '&bAfter'\nplain: Just text\n"
            );
            let d = doc("x.yml", &source);
            let Some(SyntaxAnalysis::Yaml(analysis)) = d.analysis() else {
                panic!("YAML expected");
            };
            assert!(!analysis.has_structure());
            assert!(analysis.diagnostics.iter().any(|d| d.kind == YD::Syntax));
            for (row, markup) in [(0, "&aBefore"), (2, "&dOne"), (4, "&eTwo"), (5, "&bAfter")] {
                value(&d, markup, &format!("'{markup}'"), markup);
                assert_eq!(line_values(&d, d.line_range(row), false).len(), 1);
            }
            rejected(&d, "&cBad");
            assert!(line_values(&d, d.line_range(3), true).is_empty());
            assert!(line_values(&d, d.line_range(6), false).is_empty());
            let plain = line_values(&d, d.line_range(6), true);
            assert_eq!(plain.len(), 1);
            assert_eq!(&d.text[plain[0].range.clone()], "Just text");

            let repaired = doc("x.yml", &source.replace(invalid, fixed));
            assert!(repaired.analysis().is_some_and(|analysis| {
                matches!(analysis, SyntaxAnalysis::Yaml(a) if a.has_structure() && a.diagnostics.is_empty())
            }));
            assert!(at(&repaired, point(&repaired, "&cBad")).is_some());

            // Ожидающая анализа новая ревизия не наследует доказательство.
            let projected = d.projected_for_test(Arc::from(source.replace("&aBefore", "&6Before")));
            rejected(&projected, "&6Before");
            rejected(&projected, "&bAfter");
            assert!(line_values(&projected, projected.line_range(6), true).is_empty());
        }
    }

    #[test]
    fn yaml_does_not_promote_content_of_an_error_root_or_complex_key() {
        let broken = doc(
            "x.yml",
            "before: '&aBefore'\nlocal:\n  bad: \"&cBad\" trailing\nnext: '&bAfter'\n",
        );
        let Some(SyntaxAnalysis::Yaml(analysis)) = broken.analysis() else {
            panic!("YAML expected");
        };
        assert!(!analysis.has_structure());
        assert!(!analysis.diagnostics.is_empty());
        // Эта грамматика возвращает ERROR для всего корня. Нельзя
        // интерпретировать похожие на значения дочерние recovery-узлы.
        assert!(
            (0..broken.line_count())
                .all(|i| { line_values(&broken, broken.line_range(i), true).is_empty() })
        );

        let valid = doc(
            "x.yml",
            "? {name: '&cNestedKey'}\n: value\nlist: ['&dArrayKey': '&aValue']\ntag: !!str '&bTagged'\nanchor: &foo '&eAnchored'\n",
        );
        value(&valid, "&aValue", "'&aValue'", "&aValue");
        for needle in ["&cNestedKey", "&dArrayKey", "&bTagged", "&eAnchored"] {
            rejected(&valid, needle);
            assert!(literal_at(&valid, point(&valid, needle)).is_none());
        }
    }

    #[test]
    fn toml_quoted_keys_look_like_strings_but_only_values_are_candidates() {
        let d = doc(
            "x.toml",
            "\"&cKey\" = 'literal'\nmsg = \"\\u0026aHello\"\narr = ['<red>one', ['&btwo']]\ninline = {\"&dInnerKey\" = '&aInnerValue'}\n# &fComment\nurl = 'https://host/?x=1&abc=2'\n[\"&eTable\"]\n'&6Dotted'.leaf = 'no'\n",
        );
        value(&d, "u0026", "\"\\u0026aHello\"", "&aHello");
        value(&d, "<red>", "'<red>one'", "<red>one");
        value(&d, "&btwo", "'&btwo'", "&btwo");
        value(&d, "&aInnerValue", "'&aInnerValue'", "&aInnerValue");
        for needle in [
            "&cKey",
            "&dInnerKey",
            "&fComment",
            "https://",
            "&eTable",
            "&6Dotted",
        ] {
            rejected(&d, needle);
        }
        assert!(decode(ValueKind::Toml, "\"\\q&a\"").is_none());
    }

    #[test]
    fn properties_exact_value_range_and_utf16_escapes() {
        let d = doc(
            "x.properties",
            "&cKey=plain\nmsg=\\u0026aHi \\uD83D\\uDE00\n# &bComment\nurl=https://host/?x=1&abc=2\n\\u0026\\u0064\\u004B=plain\nnumber=123\n",
        );
        value(&d, "uD83D", "\\u0026aHi \\uD83D\\uDE00", "&aHi 😀");
        for needle in ["&cKey", "&bComment", "https://", "u0064", "123"] {
            rejected(&d, needle);
        }
        assert!(decode(ValueKind::Properties, "&a\\uZZZZ").is_none());
        assert!(decode(ValueKind::Properties, "&a\\uD800").is_none());
    }

    #[test]
    fn hocon_rejects_key_include_and_concatenation() {
        let d = doc(
            "x.conf",
            "\"&cKey\" = \"literal\"\nmsg = \"\\u0026aHi\"\ninclude \"&bfile\"\nconcat = \"&dStart\" ${thing}\narray = [\"&aItem\"]\n# &fComment\nurl = \"https://host/?x=1&abc=2\"\n",
        );
        value(&d, "u0026", "\"\\u0026aHi\"", "&aHi");
        value(&d, "&aItem", "\"&aItem\"", "&aItem");
        for needle in ["&cKey", "&bfile", "&dStart", "&fComment", "https://"] {
            rejected(&d, needle);
        }
        assert!(decode(ValueKind::Hocon, "${&aOther}").is_none());
    }

    #[test]
    fn json_and_toml_keep_independent_values_around_local_error() {
        let d = doc(
            "x.json",
            r#"{"before":{"color":"&aBefore"},"broken": ,"after":{"color":"&cAfter"},"&dKey":"plain"}"#,
        );
        let Some(SyntaxAnalysis::Json(analysis)) = d.analysis() else {
            panic!("JSON expected")
        };
        assert!(!analysis.has_structure());
        assert!(!analysis.diagnostics.is_empty());
        value(&d, "&aBefore", "\"&aBefore\"", "&aBefore");
        value(&d, "&cAfter", "\"&cAfter\"", "&cAfter");
        rejected(&d, "&dKey");
        let bad_escape = doc(
            "x.json",
            r#"{"before":"&aBefore","bad":"&b\q","second":"&d\uZZZZ","after":"&cAfter"}"#,
        );
        value(&bad_escape, "&aBefore", "\"&aBefore\"", "&aBefore");
        value(&bad_escape, "&cAfter", "\"&cAfter\"", "&cAfter");
        rejected(&bad_escape, "&b");
        rejected(&bad_escape, "&d");

        let d = doc(
            "x.toml",
            "[before]\ncolor = '&aBefore'\n[broken]\noops = ]\n[after]\ncolor = '&cAfter'\n'&dKey' = 'plain'\n",
        );
        let Some(SyntaxAnalysis::Toml(analysis)) = d.analysis() else {
            panic!("TOML expected")
        };
        assert!(!analysis.has_structure());
        assert!(!analysis.diagnostics.is_empty());
        value(&d, "&aBefore", "'&aBefore'", "&aBefore");
        value(&d, "&cAfter", "'&cAfter'", "&cAfter");
        rejected(&d, "&dKey");
        let projected = d.projected_for_test(Arc::from(d.text.replace("&aBefore", "&6Edited")));
        rejected(&projected, "&6Edited");
        rejected(&projected, "&cAfter");
    }

    #[test]
    fn properties_distinguishes_all_invalid_logical_records_from_good_values() {
        let d = doc(
            "x.properties",
            "before=&aBefore\nbad=&b\\u00ZZ\n\\u00ZZ=&dInvalidKey\nafter=&cAfter\ncontinued=&eFirst\\\n  continuation\n",
        );
        let Some(SyntaxAnalysis::Properties(a)) = d.analysis() else {
            panic!("Properties expected")
        };
        assert_eq!(a.diagnostics.len(), 1);
        value(&d, "&aBefore", "&aBefore", "&aBefore");
        value(&d, "&cAfter", "&cAfter", "&cAfter");
        for needle in ["&b", "&dInvalidKey", "&eFirst"] {
            rejected(&d, needle);
        }
    }

    #[test]
    fn hocon_retains_values_through_known_local_errors_but_not_unknown_suffix() {
        let d = doc(
            "x.conf",
            "before {color = \"&aBefore\"}\nbad = ]\nother = \"&b\\q\"\nsecond = \"&d\\uZZZZ\"\nafter {color = \"&cAfter\"}\n",
        );
        let Some(SyntaxAnalysis::Hocon(a)) = d.analysis() else {
            panic!("HOCON expected")
        };
        assert!(!a.has_structure());
        assert_eq!(a.diagnostics.len(), 1);
        value(&d, "&aBefore", "\"&aBefore\"", "&aBefore");
        value(&d, "&cAfter", "\"&cAfter\"", "&cAfter");
        rejected(&d, "&b");
        rejected(&d, "&d");
        let fatal = doc(
            "x.conf",
            "before {color = \"&aBefore\"}\nbad = [\n  \"&bUnclosed\",\n  }\nafter {color = \"&cUnknown\"}\n",
        );
        value(&fatal, "&aBefore", "\"&aBefore\"", "&aBefore");
        rejected(&fatal, "&cUnknown");
    }

    #[test]
    fn invalid_key_escapes_do_not_certify_their_field_values() {
        let json = doc(
            "x.json",
            r#"{"before":"&aBefore","bad\uZZZZ":"&bNo","also\uQQQQ":"&dNo","after":"&cAfter"}"#,
        );
        value(&json, "&aBefore", "\"&aBefore\"", "&aBefore");
        value(&json, "&cAfter", "\"&cAfter\"", "&cAfter");
        rejected(&json, "&bNo");
        rejected(&json, "&dNo");

        let hocon = doc(
            "x.conf",
            "before = \"&aBefore\"\n\"bad\\q\" = \"&bNo\"\n\"also\\q\" = \"&dNo\"\nafter = \"&cAfter\"\n",
        );
        value(&hocon, "&aBefore", "\"&aBefore\"", "&aBefore");
        value(&hocon, "&cAfter", "\"&cAfter\"", "&cAfter");
        rejected(&hocon, "&bNo");
        rejected(&hocon, "&dNo");
    }

    #[test]
    fn lost_context_is_not_proof_of_value_role() {
        let long_key = doc(
            "x.toml",
            &format!(
                "arr = [{{\"&cKey\"{}= '&aValue'}}]",
                " ".repeat(MAX_CONTEXT_BYTES + 1)
            ),
        );
        rejected(&long_key, "&cKey");
        let complex = doc(
            "x.yml",
            &format!("? {}'&eInner'{}\n: value\n", "[".repeat(18), "]".repeat(18)),
        );
        rejected(&complex, "&eInner");
        let late_colon = doc(
            "x.yml",
            &format!(
                "? ['&fKey']{}\n: value\n",
                " ".repeat(MAX_CONTEXT_BYTES + 1)
            ),
        );
        rejected(&late_colon, "&fKey");
    }

    #[test]
    fn stale_invalid_scripts_and_over_budget_values_are_not_candidates() {
        let d = doc("x.json", r#"{"v":"&aHi"}"#);
        let stale = d.projected_for_test(Arc::from(r#"{"v":"&bHi"}"#));
        rejected(&stale, "&bHi");
        let invalid = doc("x.json", r#"{"v":"&aHi",}"#);
        // Завершённая пара не теряет роль из-за лишней запятой после неё.
        value(&invalid, "&aHi", "\"&aHi\"", "&aHi");
        let broken_value = doc("x.json", r#"{"v":"&aHi\q"}"#);
        rejected(&broken_value, "&aHi");
        let script = doc("x.sh", "echo '&aHi'");
        rejected(&script, "&aHi");
        let long = doc(
            "x.json",
            &format!("{{\"v\":\"&a{}\"}}", "x".repeat(MAX_VALUE_BYTES)),
        );
        rejected(&long, "&a");
    }
}
