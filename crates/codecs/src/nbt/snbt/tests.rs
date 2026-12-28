use super::super::{Compression, MAX_DEPTH, NbtDocument, TagKind, decode};
use super::{
    MAX_SNBT_BYTES, MAX_SNBT_LINE_COLUMNS, MAX_SNBT_LINES, MAX_SNBT_NODES, NbtSnbtError,
    NbtSnbtLimitation, SnbtTokenKind, analyze_snbt, compress,
};
use std::sync::Arc;

fn named(raw: &mut Vec<u8>, kind: TagKind, key: &str, value: &[u8]) {
    raw.push(kind as u8);
    string(raw, key);
    raw.extend_from_slice(value);
}

fn string(raw: &mut Vec<u8>, value: &str) {
    let encoded = simd_cesu8::mutf8::encode(value);
    raw.extend_from_slice(&u16::try_from(encoded.len()).unwrap().to_be_bytes());
    raw.extend_from_slice(&encoded);
}

fn root(name: &str) -> Vec<u8> {
    let mut raw = vec![TagKind::Compound as u8];
    string(&mut raw, name);
    raw
}

fn empty() -> Arc<NbtDocument> {
    Arc::new(decode(vec![10, 0, 0, 0]).unwrap())
}

fn decode_raw(mut raw: Vec<u8>) -> Arc<NbtDocument> {
    raw.push(0);
    Arc::new(decode(raw).unwrap())
}

fn fixture(byte: i8) -> Vec<u8> {
    use TagKind::*;
    let mut raw = root("Уровень\u{0}😀");
    named(&mut raw, Byte, "same", &byte.to_be_bytes());
    named(&mut raw, Short, "same", &(-300i16).to_be_bytes());
    named(&mut raw, Int, "minimum", &i32::MIN.to_be_bytes());
    named(&mut raw, Long, "exact", &9007199254740993i64.to_be_bytes());
    named(&mut raw, Float, "negative_zero", &(-0.0f32).to_be_bytes());
    named(&mut raw, Double, "subnormal", &1u64.to_be_bytes());
    named(&mut raw, ByteArray, "bytes", &[0, 0, 0, 2, 0x80, 0xff]);
    named(&mut raw, IntArray, "empty_ints", &0i32.to_be_bytes());
    let mut longs = 1i32.to_be_bytes().to_vec();
    longs.extend_from_slice(&i64::MAX.to_be_bytes());
    named(&mut raw, LongArray, "longs", &longs);
    let mut str_data = Vec::new();
    string(&mut str_data, "кавычки \"'\\\n\t\0😀\u{202e}\u{0080}");
    named(&mut raw, String, "1:unicode", &str_data);
    let mut nested = Vec::new();
    named(&mut nested, List, "ordinary_empty", &[0, 0, 0, 0, 0]);
    named(&mut nested, List, "values", &[2, 0, 0, 0, 2, 0, 5, 0, 7]);
    nested.push(0);
    named(&mut raw, Compound, "nested", &nested);
    raw.push(0);
    raw
}

#[test]
fn lossless_text_and_local_edit_for_all_tags_and_compression() {
    let raw = fixture(-128);
    for mode in [Compression::Raw, Compression::Gzip, Compression::Zlib] {
        let input = match mode {
            Compression::Raw => raw.clone(),
            _ => compress(mode, &raw).unwrap(),
        };
        let doc = Arc::new(decode(input).unwrap());
        let snbt = doc.project_snbt().unwrap();
        for required in [
            "same: -128b",
            "same: -300s",
            "exact: 9007199254740993L",
            "negative_zero: -0.0f",
            "bytes: [B; -128b, -1b]",
            "empty_ints: [I;]",
            "longs: [L; 9223372036854775807L]",
            "\"1:unicode\": ",
            "\\x00",
            "\\u202E",
            "\\x80",
            "ordinary_empty: []",
        ] {
            assert!(snbt.contains(required), "отсутствует {required:?}: {snbt}");
        }
        assert!(!snbt.contains('\u{202e}'));
        assert!(!snbt.contains('\u{0080}'));
        assert!(analyze_snbt(&snbt).error.is_none());
        let noop = doc.prepare_snbt(&snbt).unwrap();
        assert!(noop.bytes().is_none());
        assert!(Arc::ptr_eq(noop.baseline(), &doc));
        let changed = doc
            .prepare_snbt(&snbt.replace("same: -128b", "same: -127b"))
            .unwrap();
        assert!(Arc::ptr_eq(changed.baseline(), &doc));
        let reopened = decode(changed.bytes().unwrap().to_vec()).unwrap();
        assert_eq!(reopened.compression(), mode);
        assert_eq!(reopened.bytes.as_ref(), fixture(-127));
        assert_eq!(
            reopened.name(reopened.root()).as_deref(),
            Some("Уровень\0😀")
        );
    }
}

#[test]
fn actual_lexemes_drive_direct_type_edits_and_bounded_highlights() {
    let doc = empty();
    let snbt = r#"{Count: 1, Count: 1L, bool: true, str: 'true', hex: 0xFFub, signed: -0xFFss, bin: 0b1000_0000ub, neg: -0e10d, sub: 1e-45f, tiny: 5e-324d, bytes: [B; 127, -128b], ints: [I; 1, -2b, -3s], longs: [L; 0xFFFFFFFFFFFFFFFF, 9L, 1_000i,], list: [0b, 1B,], text: "\uD83D\uDE00\\\x00", name: unquoted,}"#;
    let analysis = analyze_snbt(snbt);
    assert_eq!(analysis.error, None);
    assert!(
        analysis
            .tokens
            .windows(2)
            .all(|pair| pair[0].range().end <= pair[1].range().start)
    );
    for (spelling, kind) in [
        ("Count", SnbtTokenKind::Key),
        ("1L", SnbtTokenKind::Number),
        ("true", SnbtTokenKind::Keyword),
        ("'true'", SnbtTokenKind::String),
        ("[", SnbtTokenKind::Punctuation),
    ] {
        assert!(
            analysis
                .tokens
                .iter()
                .any(|token| token.kind == kind && &snbt[token.range()] == spelling)
        );
    }
    let prepared = doc.prepare_snbt(snbt).unwrap();
    let reopened = decode(prepared.bytes().unwrap().to_vec()).unwrap();
    let ids: Vec<_> = reopened.children(0).collect();
    let value = |index: usize| reopened.value(ids[index]).unwrap().into_owned();
    assert_eq!(reopened.node(ids[0]).unwrap().kind, TagKind::Int);
    assert_eq!(reopened.node(ids[1]).unwrap().kind, TagKind::Long);
    assert_eq!(reopened.node(ids[2]).unwrap().kind, TagKind::Byte);
    assert_eq!(reopened.node(ids[3]).unwrap().kind, TagKind::String);
    assert_eq!(value(4), "-1");
    assert_eq!(value(5), "-255");
    assert_eq!(value(6), "-128");
    assert_eq!(value(7), "-0");
    let payload =
        |index: usize| &reopened.bytes[reopened.node(ids[index]).unwrap().payload.range()];
    assert_eq!(payload(8), 1u32.to_be_bytes());
    assert_eq!(payload(9), 1u64.to_be_bytes());
    for (index, expected) in [
        (10, &[127, -128][..]),
        (11, &[1, -2, -3][..]),
        (12, &[-1, 9, 1_000][..]),
    ] {
        for (i, &v) in expected.iter().enumerate() {
            assert_eq!(reopened.array_value(ids[index], i as u32), Some(v));
        }
    }
    assert_eq!(value(14), "😀\\\0");
    assert_eq!(value(15), "unquoted");
    let canonical = reopened.project_snbt().unwrap();
    let updated = prepared.into_document();
    assert!(updated.prepare_snbt(&canonical).unwrap().bytes().is_none());
}

#[test]
fn grammar_rejects_malformed_input_and_lossy_numeric_changes() {
    let doc = empty();
    for text in [
        "[1]",
        "{x:}",
        "{x:1} trailing",
        "{x:1 x:2}",
        "{x:1,,}",
        "{x:[1, 2L]}",
        "{x:[B; 128]}",
        "{x:[B;true]}",
        "{x:[I; 1L]}",
        "{x:[L; 1.0]}",
        "{x:[X;1]}",
        "{x:128b}",
        "{x:32768s}",
        "{x:2147483648}",
        "{x:9223372036854775808L}",
        "{x:1e999d}",
        "{x:1e-500d}",
        "{x:1e-50f}",
        "{x:9007199254740993d}",
        "{x:16777217f}",
        "{x:012}",
        "{x:10_}",
        "{x:-0xff}",
        "{x:-255ub}",
        "{x:0b102}",
        "{x:--1}",
        "{x:}",
        r#"{x:"\q"}"#,
        r#"{x:"\uD800"}"#,
        r#"{x:"\uD800\u0041"}"#,
        r#"{x:"\uDC00"}"#,
        r#"{x:"\U00110000"}"#,
        r#"{x:"\uШ"}"#,
        r#"{x:"я\"}"#,
        r#"{"": 1}"#,
        "{x:uuid('bad')}",
    ] {
        let error = analyze_snbt(text)
            .error
            .unwrap_or_else(|| panic!("принят неверный SNBT: {text}"));
        assert_eq!(doc.prepare_snbt(text).unwrap_err(), error, "{text}");
        if let Some(at) = error.offset() {
            assert!(text.is_char_boundary(at), "{text}: {at}");
        }
    }
    assert_eq!(
        analyze_snbt("{x:[1, 2L]}").error,
        Some(NbtSnbtError::MixedList(7))
    );
    assert_eq!(
        analyze_snbt("{x:128b}").error,
        Some(NbtSnbtError::InvalidNumber(3))
    );
}

#[test]
fn semantic_error_does_not_remove_later_tokens_or_allow_save() {
    let source = "{a:[1, 2L], b:300b, c:{next:[I; 1, 2]}}";
    let analysis = analyze_snbt(source);
    assert_eq!(analysis.error, Some(NbtSnbtError::MixedList(7)));
    assert!(analysis.structurally_complete);
    assert!(
        analysis
            .tokens
            .iter()
            .any(|token| token.kind == SnbtTokenKind::Key && &source[token.range()] == "next")
    );
    assert_eq!(analysis.tokens.last().unwrap().range().end, source.len());
    assert_eq!(
        empty().prepare_snbt(source).unwrap_err(),
        analysis.error.unwrap()
    );

    let source = "{a:300b, c:[I; 1,";
    let analysis = analyze_snbt(source);
    assert_eq!(analysis.error, Some(NbtSnbtError::InvalidNumber(3)));
    assert!(!analysis.structurally_complete);
    assert_eq!(
        empty().prepare_snbt(source).unwrap_err(),
        analysis.error.unwrap()
    );
}

#[test]
fn an_earlier_semantic_error_does_not_hide_a_later_resource_limit_from_analysis() {
    let source = format!(
        "{{bad:300b, deep:{}0{}}}",
        "[".repeat(super::super::MAX_DEPTH + 1),
        "]".repeat(super::super::MAX_DEPTH + 1)
    );
    let analysis = analyze_snbt(&source);
    assert_eq!(analysis.error, Some(NbtSnbtError::InvalidNumber(5)));
    assert!(!analysis.structurally_complete);
    assert!(analysis.resource_limited);
}

#[test]
fn nonrepresentable_binary_is_readable_but_never_rewritten_as_snbt() {
    for (kind, name, value, limitation) in [
        (
            TagKind::Float,
            "float",
            &0x7fa0_1234u32.to_be_bytes()[..],
            NbtSnbtLimitation::NonFinite,
        ),
        (
            TagKind::Double,
            "double",
            &f64::NEG_INFINITY.to_be_bytes()[..],
            NbtSnbtLimitation::NonFinite,
        ),
        (
            TagKind::List,
            "typed",
            &[8, 0, 0, 0, 0][..],
            NbtSnbtLimitation::TypedEmptyList,
        ),
        (
            TagKind::Int,
            "",
            &1i32.to_be_bytes()[..],
            NbtSnbtLimitation::EmptyKey,
        ),
    ] {
        let mut raw = root("");
        named(&mut raw, kind, name, value);
        let doc = decode_raw(raw);
        let error = NbtSnbtError::ReadOnly(limitation);
        assert_eq!(doc.project_snbt().unwrap_err(), error);
        assert_eq!(doc.prepare_snbt("{}").unwrap_err(), error);
        let id = doc.children(0).next().unwrap();
        assert_eq!(doc.node(id).unwrap().kind, kind);
        if matches!(kind, TagKind::Float | TagKind::Double) {
            assert_eq!(&doc.bytes[doc.node(id).unwrap().payload.range()], value);
        }
    }
}

#[test]
fn resource_bounds_and_reopening_pretty_printed_documents() {
    let doc = empty();
    let oversized = " ".repeat(MAX_SNBT_BYTES + 1);
    assert_eq!(analyze_snbt(&oversized).error, Some(NbtSnbtError::Limit));
    assert!(
        analyze_snbt(&format!(
            "{{x:{}{}}}",
            "[".repeat(MAX_DEPTH - 1),
            "]".repeat(MAX_DEPTH - 1)
        ))
        .error
        .is_none()
    );
    let too_deep = format!("{{x:{}{}}}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
    assert_eq!(analyze_snbt(&too_deep).error, Some(NbtSnbtError::Limit));
    let large_array = format!("{{x:[B;{}]}}", "1b,".repeat(MAX_SNBT_NODES - 1));
    assert_eq!(analyze_snbt(&large_array).error, Some(NbtSnbtError::Limit));
    let long_array = format!("{{x:[L;{}]}}", "9223372036854775807L,".repeat(5_000));
    let prepared = doc.prepare_snbt(&long_array).unwrap();
    let saved = prepared.into_document();
    let text = saved.project_snbt().unwrap();
    assert_eq!(text.lines().count(), 317);
    assert!(text.lines().all(|l| l.len() < 400));
    assert!(saved.prepare_snbt(&text).unwrap().bytes().is_none());
    let too_many_rows = format!("{{x:[{}]}}", "1,".repeat(MAX_SNBT_LINES));
    assert!(analyze_snbt(&too_many_rows).error.is_none());
    assert_eq!(
        doc.prepare_snbt(&too_many_rows).unwrap_err(),
        NbtSnbtError::Limit
    );
    let too_many_columns = format!("{{x:\"{}\"}}", "\u{202e}".repeat(MAX_SNBT_LINE_COLUMNS / 6));
    assert!(analyze_snbt(&too_many_columns).error.is_none());
    assert_eq!(
        doc.prepare_snbt(&too_many_columns).unwrap_err(),
        NbtSnbtError::Limit
    );
    let too_large_mutf8 = format!("{{x:\"{}\"}}", "😀".repeat(u16::MAX as usize / 6 + 1));
    assert!(matches!(
        analyze_snbt(&too_large_mutf8).error,
        Some(NbtSnbtError::Encoding(3))
    ));
}

#[test]
fn finite_ieee_values_reopen_with_identical_bits() {
    let mut raw = root("");
    let mut bits = 1u64;
    for _ in 0..512 {
        bits = bits.wrapping_mul(6364136223846793005).wrapping_add(1);
        let float = bits as u32;
        if f32::from_bits(float).is_finite() {
            named(&mut raw, TagKind::Float, "f", &float.to_be_bytes());
        }
        if f64::from_bits(bits).is_finite() {
            named(&mut raw, TagKind::Double, "d", &bits.to_be_bytes());
        }
    }
    let doc = decode_raw(raw);
    let text = doc.project_snbt().unwrap();
    assert!(doc.prepare_snbt(&text).unwrap().bytes().is_none());
}
