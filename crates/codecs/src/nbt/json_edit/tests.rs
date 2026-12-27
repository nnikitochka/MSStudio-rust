use super::*;
use crate::nbt::{TagKind::*, decode};

fn string(out: &mut Vec<u8>, name: &str) {
    let encoded = simd_cesu8::mutf8::encode(name);
    out.extend_from_slice(&(encoded.len() as u16).to_be_bytes());
    out.extend_from_slice(&encoded);
}
fn tag(out: &mut Vec<u8>, kind: TagKind, name: &str, payload: &[u8]) {
    out.push(kind as u8);
    string(out, name);
    out.extend_from_slice(payload);
}
fn example() -> Vec<u8> {
    let mut raw = vec![Compound as u8];
    string(&mut raw, "level😀\0");
    tag(&mut raw, Byte, "small", &(-3i8).to_be_bytes());
    tag(&mut raw, Int, "x", &1i32.to_be_bytes());
    tag(&mut raw, Long, "long", &i64::MAX.to_be_bytes());
    tag(&mut raw, Float, "nan", &0x7fc0_1234u32.to_be_bytes());
    tag(
        &mut raw,
        Double,
        "nan64",
        &0x7ff8_1234_5678_9abcu64.to_be_bytes(),
    );
    tag(&mut raw, Byte, "duplicate", &1i8.to_be_bytes());
    tag(&mut raw, Long, "duplicate", &2i64.to_be_bytes());
    tag(&mut raw, ByteArray, "bytes", &[0, 0, 0, 2, 255, 1]);
    tag(
        &mut raw,
        List,
        "list",
        &[Short as u8, 0, 0, 0, 2, 0, 1, 0, 2],
    );
    tag(&mut raw, List, "empty", &[Int as u8, 0, 0, 0, 0]);
    raw.push(0);
    raw
}
fn doc(raw: Vec<u8>) -> Arc<NbtDocument> {
    Arc::new(decode(raw).unwrap())
}
fn choice(analysis: &NbtJsonAnalysis, kind: NbtType) -> NbtChoices {
    assert_eq!(analysis.unresolved.len(), 1);
    NbtChoices {
        revision: analysis.revision,
        selections: vec![NbtTypeChoice {
            at: analysis.unresolved[0].range.start,
            ty: kind,
        }],
    }
}
fn find(doc: &NbtDocument, key: &str) -> Vec<NodeId> {
    doc.children(doc.root())
        .filter(|&id| doc.name(id).as_deref() == Some(key))
        .collect()
}

#[test]
fn projection_is_valid_json_typed_ordered_and_noop_is_exact() {
    let doc = doc(example());
    let p = doc.project_json().unwrap();
    assert!(serde_json::from_str::<serde::de::IgnoredAny>(&p.text).is_ok());
    assert_eq!(p.text.matches("\"duplicate\"").count(), 2);
    assert!(p.text.contains("\"long\": 9223372036854775807"));
    assert!(p.text.contains("\"nan\": \"NaN\""));
    let analysis = doc.analyze_json(&p.text, None).unwrap();
    assert!(analysis.unresolved.is_empty());
    let source_geometry = |hints: &[NbtJsonHint]| {
        hints
            .iter()
            .map(|hint| (hint.range.clone(), hint.ty, hint.origin))
            .collect::<Vec<_>>()
    };
    assert_eq!(source_geometry(&p.hints), source_geometry(&analysis.hints));
    assert_eq!(p.revision, analysis.revision);
    let none = doc.prepare_json(&format!("\n{}\n", p.text), None).unwrap();
    assert!(none.bytes().is_none());
    assert!(Arc::ptr_eq(none.baseline(), &doc));
    assert!(Arc::ptr_eq(&none.into_document(), &doc));
}
#[test]
fn editing_existing_scalars_preserves_other_bits_root_name_types_and_compression() {
    let raw = example();
    for (kind, input) in [
        (Compression::Raw, raw.clone()),
        (
            Compression::Gzip,
            compress(Compression::Gzip, &raw).unwrap(),
        ),
        (
            Compression::Zlib,
            compress(Compression::Zlib, &raw).unwrap(),
        ),
    ] {
        let doc = doc(input);
        let p = doc.project_json().unwrap();
        let edited = p.text.replace("\"x\": 1", "\"x\": 42");
        let prepared = doc.prepare_json(&edited, None).unwrap();
        let bytes = prepared.bytes().unwrap();
        let actual = decode(bytes.to_vec()).unwrap();
        assert_eq!(actual.compression(), kind);
        assert_eq!(actual.name(actual.root()).as_deref(), Some("level😀\0"));
        let x = find(&actual, "x")[0];
        assert_eq!(actual.node(x).unwrap().kind, Int);
        assert_eq!(actual.value(x).as_deref(), Some("42"));
        for (key, bits) in [
            ("nan", 0x7fc0_1234u32.to_be_bytes().to_vec()),
            ("nan64", 0x7ff8_1234_5678_9abcu64.to_be_bytes().to_vec()),
        ] {
            let node = actual.node(find(&actual, key)[0]).unwrap();
            assert_eq!(&actual.bytes[node.payload.range()], bits);
        }
        let duplicates = find(&actual, "duplicate");
        assert_eq!(duplicates.len(), 2);
        assert_eq!(actual.node(duplicates[0]).unwrap().kind, Byte);
        assert_eq!(actual.node(duplicates[1]).unwrap().kind, Long);
        assert_eq!(
            actual.node(find(&actual, "empty")[0]).unwrap().list_type,
            Some(Int)
        );
    }
}
#[test]
fn unique_key_reorder_new_numeric_and_array_choices_and_stale_blocks() {
    let mut raw = vec![10, 0, 0];
    tag(&mut raw, Byte, "byte", &[7]);
    tag(&mut raw, Long, "long", &2i64.to_be_bytes());
    raw.push(0);
    let doc = doc(raw);
    let edited = r#"{"long":3,"byte":8,"new":9007199254740993,"nested":{"text":"hi"}}"#;
    let a = doc.analyze_json(edited, None).unwrap();
    assert_eq!(a.unresolved.len(), 1);
    assert!(a.unresolved[0].options.contains(&NbtType::simple(Long)));
    assert!(!a.unresolved[0].options.contains(&NbtType::simple(Int)));
    assert!(matches!(
        doc.prepare_json(edited, None),
        Err(NbtJsonError::MissingType(_))
    ));
    let choices = choice(&a, NbtType::simple(Long));
    let next = doc
        .prepare_json(edited, Some(&choices))
        .unwrap()
        .into_document();
    let names: Vec<_> = next
        .children(next.root())
        .map(|id| next.name(id).unwrap().into_owned())
        .collect();
    assert_eq!(names, ["long", "byte", "new", "nested"]);
    assert_eq!(next.node(find(&next, "byte")[0]).unwrap().kind, Byte);
    assert_eq!(
        next.value(find(&next, "new")[0]).as_deref(),
        Some("9007199254740993")
    );
    assert_eq!(
        doc.prepare_json(&edited.replace("hi", "bye"), Some(&choices))
            .unwrap_err(),
        NbtJsonError::StaleChoices
    );
    let array = r#"{"byte":8,"a":[1,-2,3]}"#;
    let a = doc.analyze_json(array, None).unwrap();
    let choices = choice(&a, NbtType::simple(ByteArray));
    let next = doc
        .prepare_json(array, Some(&choices))
        .unwrap()
        .into_document();
    let id = find(&next, "a")[0];
    assert_eq!(next.node(id).unwrap().kind, ByteArray);
    assert_eq!(next.array_value(id, 1), Some(-2));
    let a = doc.analyze_json(r#"{"byte":999}"#, None).unwrap();
    assert_eq!(a.unresolved.len(), 1);
    assert!(!a.unresolved[0].options.contains(&NbtType::simple(Byte)));
    assert!(a.unresolved[0].options.contains(&NbtType::simple(Short)));
}
#[test]
fn duplicate_change_requires_choices_only_when_provenance_is_ambiguous() {
    let mut raw = vec![10, 0, 0];
    tag(&mut raw, Byte, "same", &[1]);
    tag(&mut raw, Long, "same", &2i64.to_be_bytes());
    raw.push(0);
    let previous = doc(raw);
    // Единственное изменённое значение, остальной дубликат доказуемо
    // узнаётся по другой лексеме. Типы не теряются и новый ключ не сливается.
    let next = previous
        .prepare_json(r#"{"same":3,"same":2}"#, None)
        .unwrap()
        .into_document();
    let ids = find(&next, "same");
    assert_eq!(next.node(ids[0]).unwrap().kind, Byte);
    assert_eq!(next.node(ids[1]).unwrap().kind, Long);
    let mut raw = vec![10, 0, 0];
    tag(&mut raw, Byte, "same", &[1]);
    tag(&mut raw, Long, "same", &1i64.to_be_bytes());
    raw.push(0);
    let doc = doc(raw);
    let edited = r#"{"same":3,"same":1}"#;
    let a = doc.analyze_json(edited, None).unwrap();
    assert_eq!(a.unresolved.len(), 2);
    let choices = NbtChoices {
        revision: a.revision,
        selections: vec![
            NbtTypeChoice {
                at: a.unresolved[0].range.start,
                ty: NbtType::simple(Byte),
            },
            NbtTypeChoice {
                at: a.unresolved[1].range.start,
                ty: NbtType::simple(Long),
            },
        ],
    };
    let next = doc
        .prepare_json(edited, Some(&choices))
        .unwrap()
        .into_document();
    let ids = find(&next, "same");
    assert_eq!(ids.len(), 2);
    assert_eq!(next.node(ids[0]).unwrap().kind, Byte);
    assert_eq!(next.node(ids[1]).unwrap().kind, Long);
    assert_eq!(next.value(ids[0]).as_deref(), Some("3"));
}

#[test]
fn lists_inherit_type_changed_arrays_strict_and_invalid_json_fail() {
    let doc = doc(example());
    let p = doc.project_json().unwrap();
    let text = p.text.replace(
        "\"list\": [\n    1,\n    2\n  ]",
        "\"list\": [\n    3,\n    4,\n    5\n  ]",
    );
    assert_ne!(text, p.text);
    let next = doc.prepare_json(&text, None).unwrap().into_document();
    let id = find(&next, "list")[0];
    assert_eq!(next.node(id).unwrap().list_type, Some(Short));
    assert_eq!(next.children(id).count(), 3);
    for bad in [
        "{\"x\":true}",
        "{\"x\":null}",
        "{\"x\":01}",
        "{\"x\":1,}",
        "[]",
        "{\"x\":[1,]}",
        "{\"x\":\"\\uD800\"}",
    ] {
        assert!(doc.prepare_json(bad, None).is_err(), "{bad}");
    }
    let array = r#"{"bytes":[-128,127,9],"empty":[]}"#;
    let next = doc.prepare_json(array, None).unwrap().into_document();
    let id = find(&next, "bytes")[0];
    assert_eq!(next.array_value(id, 2), Some(9));
    assert_eq!(
        next.node(find(&next, "empty")[0]).unwrap().list_type,
        Some(Int)
    );
    assert!(doc.prepare_json(r#"{"bytes":[999]}"#, None).is_err());
}
#[test]
fn editable_projection_limits_and_utf16_encoding() {
    let mut raw = vec![10, 0, 0, 7, 0, 1, b'a'];
    raw.extend_from_slice(&100_000i32.to_be_bytes());
    raw.extend(std::iter::repeat_n(0, 100_000));
    raw.push(0);
    let large = doc(raw);
    assert_eq!(large.project_json().unwrap_err(), NbtJsonError::Limit);
    let small = doc(vec![10, 0, 0, 0]);
    let text = format!("{{\"x\":\"{}\"}}", "𐐷".repeat(11_000));
    assert!(small.prepare_json(&text, None).is_err());
    let prepared = small
        .prepare_json(r#"{"x":"Привет😀\u0000"}"#, None)
        .unwrap();
    let next = prepared.into_document();
    assert_eq!(
        next.value(find(&next, "x")[0]).as_deref(),
        Some("Привет😀\0")
    );
}

#[test]
fn unique_nan_keeps_bits_when_appending_or_prepend_and_ambiguous_nan_is_blocked() {
    let mut raw = vec![10, 0, 0];
    let mut payload = vec![Float as u8];
    payload.extend_from_slice(&2i32.to_be_bytes());
    payload.extend_from_slice(&0x7fc0_1234u32.to_be_bytes());
    payload.extend_from_slice(&1f32.to_be_bytes());
    tag(&mut raw, List, "float", &payload);
    raw.push(0);
    let previous = doc(raw);
    for (text, index) in [
        (r#"{"float":["NaN",1,2]}"#, 0),
        (r#"{"float":[2,"NaN",1]}"#, 1),
    ] {
        let next = previous.prepare_json(text, None).unwrap().into_document();
        let list = find(&next, "float")[0];
        let id = next.children(list).nth(index).unwrap();
        let span = next.node(id).unwrap().payload;
        assert_eq!(&next.bytes[span.range()], 0x7fc0_1234u32.to_be_bytes());
    }
    let mut raw = vec![10, 0, 0];
    let mut payload = vec![Float as u8];
    payload.extend_from_slice(&2i32.to_be_bytes());
    payload.extend_from_slice(&0x7fc0_1234u32.to_be_bytes());
    payload.extend_from_slice(&0x7fc0_4321u32.to_be_bytes());
    tag(&mut raw, List, "float", &payload);
    raw.push(0);
    let previous = doc(raw);
    let edited = r#"{"float":["NaN","NaN",1]}"#;
    let analysis = previous.analyze_json(edited, None).unwrap();
    assert_eq!(analysis.unresolved.len(), 2);
    assert!(analysis.unresolved.iter().all(|i| i.options.is_empty()));
    let choices = NbtChoices {
        revision: analysis.revision,
        selections: analysis
            .unresolved
            .iter()
            .map(|i| NbtTypeChoice {
                at: i.range.start,
                ty: NbtType::simple(Float),
            })
            .collect(),
    };
    assert!(matches!(
        previous.prepare_json(edited, Some(&choices)),
        Err(NbtJsonError::Unsupported(_))
    ));
}
#[test]
fn nonzero_underflow_rejected_but_true_zero_and_subnormal_allowed() {
    let mut raw = vec![10, 0, 0];
    tag(&mut raw, Float, "f", &1f32.to_be_bytes());
    raw.push(0);
    let doc = doc(raw);
    let bad = r#"{"f":1e-100}"#;
    let a = doc.analyze_json(bad, None).unwrap();
    assert!(!a.unresolved[0].options.contains(&NbtType::simple(Float)));
    assert!(a.unresolved[0].options.contains(&NbtType::simple(Double)));
    let bad = r#"{"f":1e-1000}"#;
    let a = doc.analyze_json(bad, None).unwrap();
    assert!(a.unresolved[0].options.is_empty());
    for text in [r#"{"f":0e10000}"#, r#"{"f":-0}"#, r#"{"f":1e-45}"#] {
        assert!(doc.prepare_json(text, None).is_ok(), "{text}");
    }
}
#[test]
fn typed_choices_are_bound_to_actual_baseline_and_projection_escapes_bidi() {
    let mut raw = vec![10, 0, 0];
    tag(&mut raw, Byte, "x", &[1]);
    raw.push(0);
    let byte = doc(raw);
    let mut raw = vec![10, 0, 0];
    tag(&mut raw, Long, "x", &1i64.to_be_bytes());
    raw.push(0);
    let long = doc(raw);
    assert_eq!(
        byte.project_json().unwrap().text,
        long.project_json().unwrap().text
    );
    let edited = r#"{"x":1,"new":2}"#;
    let a = byte.analyze_json(edited, None).unwrap();
    let choices = choice(&a, NbtType::simple(Int));
    assert_eq!(
        long.prepare_json(edited, Some(&choices)).unwrap_err(),
        NbtJsonError::StaleChoices
    );
    let mut raw = vec![10, 0, 0];
    let mut payload = Vec::new();
    string(&mut payload, "a\u{202e}b\u{2028}c\u{2029}d\u{200f}");
    tag(&mut raw, String, "name\u{202e}", &payload);
    raw.push(0);
    let doc = doc(raw);
    let projection = doc.project_json().unwrap();
    for code in ["\\u202e", "\\u2028", "\\u2029", "\\u200f"] {
        assert!(projection.text.contains(code));
    }
    assert!(
        doc.prepare_json(&projection.text, None)
            .unwrap()
            .bytes()
            .is_none()
    );
}

#[test]
fn compound_key_rename_preserves_proven_type_and_nan_bits() {
    let mut raw = vec![10, 0, 0];
    tag(&mut raw, Float, "old", &0x7fc0_1234u32.to_be_bytes());
    let mut nested = Vec::new();
    tag(
        &mut nested,
        Double,
        "f",
        &0x7ff8_1234_5678_9abcu64.to_be_bytes(),
    );
    tag(&mut nested, Byte, "x", &[7]);
    nested.push(0);
    tag(&mut raw, Compound, "old_container", &nested);
    raw.push(0);
    let previous = doc(raw);
    let edited = r#"{"new":"NaN","new_container":{"f":"NaN","x":7}}"#;
    let analysis = previous.analyze_json(edited, None).unwrap();
    assert!(analysis.unresolved.is_empty());
    let next = previous.prepare_json(edited, None).unwrap().into_document();
    let renamed = find(&next, "new")[0];
    let node = next.node(renamed).unwrap();
    assert_eq!(node.kind, Float);
    assert_eq!(
        &next.bytes[node.payload.range()],
        0x7fc0_1234u32.to_be_bytes()
    );
    let renamed = find(&next, "new_container")[0];
    let children: Vec<_> = next.children(renamed).collect();
    let node = next.node(children[0]).unwrap();
    assert_eq!(node.kind, Double);
    assert_eq!(
        &next.bytes[node.payload.range()],
        0x7ff8_1234_5678_9abcu64.to_be_bytes()
    );
    assert_eq!(next.node(children[1]).unwrap().kind, Byte);
    // Вложенное значение изменено вместе с именем контейнера: происхождение
    // уже не доказано. Нельзя превратить его NaN в String при Save.
    let uncertain = r#"{"old":"NaN","new_container":{"f":"NaN","x":8}}"#;
    let a = previous.analyze_json(uncertain, None).unwrap();
    assert!(a.unresolved.iter().any(|issue| issue.options.is_empty()));
    assert!(previous.prepare_json(uncertain, None).is_err());
}

#[test]
fn ambiguous_nan_renames_block_but_real_new_string_is_allowed() {
    let mut raw = vec![10, 0, 0];
    tag(&mut raw, Float, "first", &0x7fc0_1234u32.to_be_bytes());
    tag(&mut raw, Float, "second", &0x7fc0_4321u32.to_be_bytes());
    raw.push(0);
    let previous = doc(raw);
    let renamed = r#"{"one":"NaN","two":"NaN"}"#;
    let a = previous.analyze_json(renamed, None).unwrap();
    assert_eq!(a.unresolved.len(), 2);
    assert!(a.unresolved.iter().all(|issue| issue.options.is_empty()));
    assert!(matches!(
        previous.prepare_json(renamed, None),
        Err(NbtJsonError::Unsupported(_))
    ));
    let added = r#"{"first":"NaN","second":"NaN","notes":"NaN"}"#;
    let next = previous.prepare_json(added, None).unwrap().into_document();
    let id = find(&next, "notes")[0];
    assert_eq!(next.node(id).unwrap().kind, String);
    assert_eq!(next.value(id).as_deref(), Some("NaN"));
}

#[test]
fn anchored_changes_preserve_every_other_tag_and_can_undo_through_save() {
    let original = example();
    for compression in [Compression::Raw, Compression::Gzip, Compression::Zlib] {
        let input = match compression {
            Compression::Raw => original.clone(),
            kind => compress(kind, &original).unwrap(),
        };
        let baseline = doc(input);
        let projection = baseline.project_json().unwrap();
        let types = baseline
            .analyze_anchored_json(&projection.text, &[])
            .unwrap();
        let index = projection.text.find("\"x\": 1").unwrap() + 5;
        let hint = types.hints.iter().find(|h| h.range.start == index).unwrap();
        assert_eq!(hint.ty.unwrap().kind, Int);
        assert!(hint.alternatives.iter().any(|ty| ty.kind == Long));
        assert!(!hint.alternatives.iter().any(|ty| ty.kind == Int));
        let anchors = [NbtTypeAnchor {
            range: hint.range.clone(),
            exact: true,
            origin: hint.origin,
            ty: NbtType::simple(Long),
        }];
        let change = baseline
            .prepare_anchored_json(&baseline, &projection.text, &anchors)
            .unwrap();
        let saved = change.into_document();
        assert_eq!(saved.compression(), compression);
        assert_eq!(saved.node(find(&saved, "x")[0]).unwrap().kind, Long);
        assert_eq!(saved.name(saved.root()), baseline.name(baseline.root()));
        assert!(
            baseline
                .prepare_anchored_json(&saved, &projection.text, &anchors)
                .unwrap()
                .bytes()
                .is_none()
        );
        let reverted = baseline
            .prepare_anchored_json(&saved, &projection.text, &[])
            .unwrap();
        assert!(Arc::ptr_eq(reverted.baseline(), &saved));
        let decoded = decode(reverted.bytes().unwrap().to_vec()).unwrap();
        assert_eq!(decoded.compression(), compression);
        assert_eq!(&*decoded.bytes, original.as_slice());
    }
}

#[test]
fn ambiguous_new_nonfinite_tag_requires_a_choice_and_foreign_disk_is_rejected() {
    let source = doc(vec![10, 0, 0, 0]);
    let foreign = doc(vec![10, 0, 0, 0]);
    assert!(matches!(
        source.prepare_anchored_json(&foreign, "{}", &[]),
        Err(NbtJsonError::StaleChoices)
    ));
    let text = r#"{"x":"NaN"}"#;
    let changed = [NbtTypeAnchor {
        range: 1..text.len() - 1,
        exact: false,
        origin: None,
        ty: NbtType::simple(Float),
    }];
    let analysis = source.analyze_anchored_json(text, &changed).unwrap();
    let issue = analysis.unresolved.first().unwrap();
    assert!(issue.options.contains(&NbtType::simple(Float)));
    assert!(matches!(
        source.prepare_anchored_json(&source, text, &changed),
        Err(NbtJsonError::MissingType(_))
    ));
}

#[test]
fn type_menu_does_not_offer_lossy_integer_conversion_for_scalars_or_arrays() {
    let mut raw = vec![10, 0, 0];
    let long = (1_i64 << 53) + 1;
    tag(&mut raw, Long, "single", &long.to_be_bytes());
    let mut array = vec![0, 0, 0, 1];
    array.extend_from_slice(&long.to_be_bytes());
    tag(&mut raw, LongArray, "array", &array);
    let mut list = vec![Long as u8];
    list.extend_from_slice(&array);
    tag(&mut raw, List, "list", &list);
    raw.push(0);
    let source = doc(raw);
    let text = source.project_json().unwrap().text;
    let analysis = source.analyze_anchored_json(&text, &[]).unwrap();
    let choices = |name| {
        let id = find(&source, name)[0];
        analysis
            .hints
            .iter()
            .find(|hint| hint.origin == Some(id))
            .unwrap()
            .alternatives
    };
    assert!(
        !choices("single")
            .iter()
            .any(|ty| matches!(ty.kind, Float | Double))
    );
    for name in ["array", "list"] {
        assert!(
            !choices(name)
                .iter()
                .any(|ty| matches!(ty.list_element, Some(Float | Double)))
        );
    }
    assert!(choices("array").iter().any(|ty| ty == NbtType::list(Long)));
}
