use super::*;

fn marked(input: &str) -> (String, usize) {
    let (before, after) = input.split_once("<caret>").expect("fixture caret");
    (format!("{before}{after}"), before.len())
}

#[test]
fn explicit_scalar_completion_proves_path_and_whole_token() {
    for (input, token, prefix, path) in [
        ("enabled: <caret> # keep", "", "", vec!["enabled"]),
        (
            "items:\n  sword:\n    count: -1<caret>2 # keep",
            "-12",
            "-1",
            vec!["items", "sword", "count"],
        ),
        (
            "items: {sword: {ratio: 1.2<caret>5, other: 2}}",
            "1.25",
            "1.2",
            vec!["items", "sword", "ratio"],
        ),
        ("name: 'O''B<caret>rien'", "'O''Brien'", "O'B", vec!["name"]),
        (
            "name: \"пример<caret> 🙂\"",
            "\"пример 🙂\"",
            "пример",
            vec!["name"],
        ),
        ("'Ratio': 1<caret>.2", "1.2", "1", vec!["Ratio"]),
    ] {
        let (source, caret) = marked(input);
        let result = value_completion_context(&source, caret).unwrap_or_else(|| panic!("{input}"));
        assert_eq!(result.path, path, "{input}");
        assert_eq!(&source[result.range], token, "{input}");
        assert_eq!(result.prefix, prefix, "{input}");
    }
    for input in [
        "items:\n  - count: 1<caret>",
        "items: [ {count: 1<caret>} ]",
        "count: 1 # co<caret>mment",
        "count: |\n  1<caret>",
        "count: &number 1<caret>",
        "count: 1\ncount: 2<caret>",
        "coun<caret>t: 1",
        "count: [1<caret>]",
        "count: 1\n---\ncount: 2<caret>",
    ] {
        let (source, caret) = marked(input);
        assert!(
            value_completion_context(&source, caret).is_none(),
            "{input}"
        );
    }
}

#[test]
fn scalar_prefix_updates_are_utf8_safe_and_not_structural() {
    assert_eq!(value_completion_prefix("-1.25", 4).as_deref(), Some("-1.2"));
    assert_eq!(
        value_completion_prefix("'привет 🙂'", 7).as_deref(),
        Some("при")
    );
    assert_eq!(
        value_completion_prefix("'O''Brien'", 5).as_deref(),
        Some("O'B")
    );
    assert!(value_completion_prefix("'O''Brien'", 3).is_none());
    assert!(value_completion_prefix("a: b", 4).is_none());
    assert!(value_completion_prefix("a #comment", 3).is_none());
    assert!(value_completion_prefix("\"a\\q\"", 4).is_none());
}

#[test]
fn material_value_context_preserves_scalar_and_separator() {
    for (input, token, prefix) in [
        ("material: DIA<caret>MOND # keep", "DIAMOND", "DIA"),
        ("MATERIAL: diA<caret>xyz # keep", "diAxyz", "diA"),
        ("Material: DIa<caret>", "DIa", "DIa"),
        ("mAtErIaL: <caret>", "", ""),
        ("material: DIRT\nMATERIAL: DI<caret>", "DI", "DI"),
        ("'mAterial': 'di<caret>amond'", "diamond", "di"),
        ("\"MATERIAL\": \"<caret>\"", "", ""),
        ("items: {MaTeRiAl: DI<caret>A, count: 1}", "DIA", "DI"),
        ("предметы: [ {MATERIAL: <caret>, count: 1} ]", "", ""),
        ("items:\n  - mAtErIaL: D<caret>IA", "DIA", "D"),
        ("groups:\n  red:\n    material: <caret>\n", "", ""),
        ("groups:\r\n  material: <caret> # keep\r\n", "", ""),
        ("groups:\n  material: 'di<caret>amond'", "diamond", "di"),
        ("\"material\": \"<caret>\"", "", ""),
        ("items:\n  - material: D<caret>IA", "DIA", "D"),
        ("items: {material: DI<caret>A, count: 1}", "DIA", "DI"),
        ("items: [{material: <caret>, count: 1}]", "", ""),
        ("\u{feff}material: A<caret>", "A", "A"),
    ] {
        let (source, caret) = marked(input);
        let context = material_value_context(&source, caret)
            .unwrap_or_else(|| panic!("expected material in {input:?}"));
        assert_eq!(&source[context.range], token, "{input}");
        assert_eq!(context.prefix, prefix, "{input}");
    }
}

#[test]
fn material_value_with_explicit_ancestry_among_merge_and_collection_keys() {
    for (input, token, prefix) in [
        // Синтетическая форма реальной конфигурации с CRLF и merge
        // соседней группы, а не воспроизведение чужого конфига.
        (
            "defaults: &item\r\n  amount: 1\r\nitems:\r\n  item-diamond:\r\n    args:\r\n      MATERIAL: di<caret>amond\r\n    <<: *item\r\n",
            "diamond",
            "di",
        ),
        (
            "defaults: &item\n  amount: 1\nitems:\n  item:\n    args:\n      material: DI<caret>A\n    <<: *item\n",
            "DIA",
            "DI",
        ),
        (
            "defaults: &base {material: STONE}\nitem:\n  <<: *base\n  material: d<caret>",
            "d",
            "d",
        ),
        (
            "a: &a {one: 1}\nb: &b {two: 2}\nitem: {<<: [*a, *b], Material: di<caret>}\n",
            "di",
            "di",
        ),
        (
            "item:\n  <<: {amount: 1}\n  material: di<caret>\n",
            "di",
            "di",
        ),
        (
            "item:\n  ? [a, b]\n  : arbitrary\n  material: di<caret>\n",
            "di",
            "di",
        ),
        (
            "item: {[a,b]: arbitrary, Material: di<caret>}\n",
            "di",
            "di",
        ),
        (
            "item:\n  '<<': ordinary\n  material: di<caret>\n",
            "di",
            "di",
        ),
    ] {
        let (source, caret) = marked(input);
        let context = material_value_context(&source, caret)
            .unwrap_or_else(|| panic!("expected explicit material in {input:?}"));
        assert_eq!(&source[context.range], token, "{input}");
        assert_eq!(context.prefix, prefix, "{input}");
    }
}

#[test]
fn merge_alias_proof_is_local_and_uses_the_nearest_mapping_anchor() {
    for input in [
        "defaults: &base {material: STONE}\nitem:\n  <<: *base\n  MATERIAL: di<caret>\nother: *unknown\n",
        "base: &base {one: 1}\ntext: '&base'\n# &base\nitem: {<<: *base, Material: di<caret>}\n",
        "old: &base scalar\nnew: &base {one: 1}\nitem: {<<: *base, material: di<caret>}\nother: *unknown\n",
    ] {
        let (source, caret) = marked(input);
        let context = material_value_context(&source, caret)
            .unwrap_or_else(|| panic!("expected local proof: {input}"));
        assert_eq!(context.prefix, "di");
    }
    for input in [
        "base: &base scalar\nitem: {<<: *base, material: di<caret>}\n",
        "old: &base {one: 1}\nnew: &base scalar\nitem: {<<: *base, material: di<caret>}\n",
        "item: {<<: *base, material: di<caret>}\nbase: &base {one: 1}\n",
        "base: &base [1,2]\nitem: {<<: *base, material: di<caret>}\n",
        "item: {<<: *unknown, material: di<caret>}\n",
    ] {
        let (source, caret) = marked(input);
        assert!(material_value_context(&source, caret).is_none(), "{input}");
    }
}

#[test]
fn exceptional_neighbors_do_not_weaken_material_identity() {
    for input in [
        "item:\n  <<: *unknown\n  material: di<caret>\n",
        "base: &base {amount: 1}\nitem:\n  <<: *base\n  <<: *base\n  material: di<caret>\n",
        "item:\n  <<: scalar\n  material: di<caret>\n",
        "item:\n  <<: {amount: 1}\n  material: di<caret>\n  'material': STONE\n",
        "item:\n  ? [a, b]\n  : one\n  ? [a,b]\n  : two\n  material: di<caret>\n",
        "base: &key material\nitem:\n  ? *key\n  : STONE\n  material: di<caret>\n",
        "item:\n  ? !!str material\n  : STONE\n  material: di<caret>\n",
        "? [a, b]\n:\n  material: di<caret>\n",
        "item: &base\n  material: di<caret>\n",
    ] {
        let (source, caret) = marked(input);
        assert!(material_value_context(&source, caret).is_none(), "{input}");
    }
}

#[test]
fn material_context_refuses_unrelated_or_ambiguous_values() {
    for input in [
        "material<caret>: STONE",
        "materials: S<caret>",
        "item-material: S<caret>",
        "material_name: S<caret>",
        "MATERIALS: S<caret>",
        "premAtErIaL: S<caret>",
        "item-Material: S<caret>",
        "materıal: S<caret>",
        "# MATERIAL: S<caret>",
        "text: 'MATERIAL: ST<caret>ONE'",
        "MATERIAL: S<caret>\n'MATERIAL': DIRT",
        "# material: S<caret>",
        "text: 'material: ST<caret>ONE'",
        "text: |\n  material: ST<caret>ONE",
        "material:<caret>",
        "material: <caret># no separating space",
        "material: STONE # S<caret>",
        "material: [S<caret>]",
        "material: &id S<caret>",
        "material: *i<caret>d",
        "material: !!str S<caret>",
        "material: ST<caret>ONE BLOCK",
        "material: S<caret>\n'material': DIRT",
        "group: &shared\n  material: S<caret>",
        "group:\n  material: S<caret>\ngroup: {}",
        "material: S<caret>\n---\nmaterial: DIRT",
        "material: \"ST<caret>\\nONE\"",
    ] {
        let (source, caret) = marked(input);
        assert!(material_value_context(&source, caret).is_none(), "{input}");
    }
}

fn accepts(input: &str, path: &[&str], token: &str, prefix: &str, colon: bool) {
    let (source, caret) = marked(input);
    let context = key_completion_context(&source, caret).unwrap_or_else(|| {
        panic!("expected completion for {input:?}");
    });
    assert_eq!(context.mapping_path, path, "{input:?}");
    assert_eq!(source.get(context.range.clone()), Some(token), "{input:?}");
    assert_eq!(
        source.get(context.range.start..caret),
        Some(prefix),
        "{input:?}"
    );
    assert_eq!(context.prefix, prefix, "{input:?}");
    assert_eq!(context.needs_colon, colon, "{input:?}");
    assert!(context.range.start <= caret && caret <= context.range.end);
}

#[test]
fn namespaced_sound_keys_and_values_prove_exact_paths_and_separator() {
    for (input, path, token, prefix, colon) in [
        (
            "sounds:\n  minecraft:entity.ge<caret>neric.eat",
            &["sounds"][..],
            "minecraft:entity.generic.eat",
            "minecraft:entity.ge",
            true,
        ),
        (
            "sounds:\n  minecraft:entity.ge<caret>neric.eat: 1",
            &["sounds"][..],
            "minecraft:entity.generic.eat",
            "minecraft:entity.ge",
            false,
        ),
        (
            "sounds:\n  'minecraft:entity.ge<caret>neric.eat': 1",
            &["sounds"][..],
            "minecraft:entity.generic.eat",
            "minecraft:entity.ge",
            false,
        ),
        (
            "sounds:\n  minecraft:entity/foo.bar:\n    na<caret>",
            &["sounds", "minecraft:entity/foo.bar"][..],
            "na",
            "na",
            true,
        ),
        (
            "sounds:\n  'minecraft:entity/foo.bar':\n    na<caret>",
            &["sounds", "minecraft:entity/foo.bar"][..],
            "na",
            "na",
            true,
        ),
    ] {
        accepts(input, path, token, prefix, colon);
    }
    for input in [
        "sounds:\n  minecraft:<caret>",
        "sounds:\n  minecraft: entity<caret>",
        "sounds:\n  minecraft:thing: 1\n  'minecraft:thing': 2\n  ex<caret>",
    ] {
        let (source, caret) = marked(input);
        assert!(key_completion_context(&source, caret).is_none(), "{input}");
    }
    let (source, caret) = marked(
        "sounds: {minecraft:entity/foo.bar: {value: 'minecraft:entity.ge<caret>neric.eat'}}",
    );
    let ctx = value_completion_context(&source, caret).unwrap();
    assert_eq!(ctx.path, ["sounds", "minecraft:entity/foo.bar", "value"]);
    assert_eq!(ctx.prefix, "minecraft:entity.ge");
    assert_eq!(&source[ctx.range], "'minecraft:entity.generic.eat'");
    for text in [
        "minecraft:",
        "minecraft:entity.foo/",
        "minecraft:entity.foo/bar",
    ] {
        assert_eq!(
            resource_value_completion_prefix(text, text.len()).as_deref(),
            Some(text)
        );
    }
    assert!(resource_value_completion_prefix("minecraft: x", 12).is_none());
}

#[test]
fn direct_partial_and_blank_mapping_keys() {
    for (input, path, token, prefix, colon) in [
        ("<caret>", &[][..], "", "", true),
        ("ex<caret>ample", &[][..], "example", "ex", true),
        ("groups:\n  <caret>", &["groups"], "", "", true),
        ("groups:\n  ex<caret>", &["groups"], "ex", "ex", true),
        (
            "groups:\n  ex<caret>ample",
            &["groups"],
            "example",
            "ex",
            true,
        ),
        (
            "groups:\n  ex<caret>ample: 42",
            &["groups"],
            "example",
            "ex",
            false,
        ),
        (
            "groups:\n  example<caret> : 42",
            &["groups"],
            "example",
            "example",
            false,
        ),
        (
            "groups:\n  <caret>example: 42",
            &["groups"],
            "example",
            "",
            false,
        ),
        (
            "groups:\n  existing: 1\n  ex<caret>ample",
            &["groups"],
            "example",
            "ex",
            true,
        ),
        (
            "groups:\n  ex<caret>ample\n  other: 1",
            &["groups"],
            "example",
            "ex",
            true,
        ),
        (
            "groups:\n  existing: 1\n  <caret>    \n  other: 2",
            &["groups"],
            "",
            "",
            true,
        ),
        (
            "groups:\n  existing: 1\n  ex<caret>ample   \n  other: 2",
            &["groups"],
            "example",
            "ex",
            true,
        ),
    ] {
        accepts(input, path, token, prefix, colon);
    }
}

#[test]
fn nested_path_siblings_and_dedent_follow_the_actual_cst() {
    accepts(
        "groups:\n  alpha:\n    nested:\n      va<caret>lue\n  sibling: 1",
        &["groups", "alpha", "nested"],
        "value",
        "va",
        true,
    );
    accepts(
        "groups:\n  alpha:\n    x: 1\n  <caret>\nother: 2",
        &["groups"],
        "",
        "",
        true,
    );
    accepts(
        "groups:\n  alpha:\n    x: 1\n<caret>\nother: 2",
        &[],
        "",
        "",
        true,
    );
    accepts(
        "root:\n  alpha:\n    a: 1\n  beta:\n    val<caret>ue: 2",
        &["root", "beta"],
        "value",
        "val",
        false,
    );
    accepts(
        "root.group:\n  value<caret>: 3",
        &["root.group"],
        "value",
        "value",
        false,
    );
}

#[test]
fn utf8_crlf_and_bom_byte_ranges() {
    accepts(
        "\u{feff}группы:\r\n  прим<caret>ер: 1\r\n",
        &["группы"],
        "пример",
        "прим",
        false,
    );
    accepts(
        "группы:\r\n  прим<caret>ер\r\n  второй: 2\r\n",
        &["группы"],
        "пример",
        "прим",
        true,
    );
    assert!(key_completion_context("группы:", 1).is_none());
    assert!(key_completion_context("a:\r\n", 3).is_none());
    assert!(key_completion_context("x", 2).is_none());
}

#[test]
fn unsupported_or_ambiguous_contexts_are_never_completed() {
    for input in [
        "root: ex<caret>",
        "root: \"te<caret>xt\"",
        "root:\n  \"te<caret>xt\"",
        "root:\n  description: |\n    pl<caret>ain",
        "root:\n  description: >\n    sample\n    <caret>\n    text",
        "root:\n  description: word\n    con<caret>tinued",
        "root:\n  description:\n    first\n    sec<caret>ond",
        "root:\n  first<caret>\n  second",
        "# comment <caret>",
        "root: value # <caret>",
        "root:\n  - item\n  <caret>",
        "root:\n  - id:\n      value: 1\n      <caret>",
        "root:\n  - example<caret>: 1",
        "root:\n  {a<caret>: 1}",
        "root:\n  x: [1,\n    <caret>]",
        "root: &anchor\n  ex<caret>",
        "root: !tag\n  ex<caret>",
        "root:\n  <<: *base\n  ex<caret>",
        "root:\n  a: 1\n  a: 2\n  ex<caret>",
        "root:\n  a: 1\n  'a': 2\n  ex<caret>",
        "root:\n  'a: b': 1\n  \"a: b\": 2\n  ex<caret>",
        "root:\n  a: 1\nroot:\n  ex<caret>",
        "root:\n  42<caret>: 1",
        "root:\n  true<caret>: 1",
        "root:\n  ? ex<caret>\n  : 1",
        "groups:\n\tex<caret>",
        "groups:\n  \"broken\n  ex<caret>",
        "---\nroot: 1\n---\nother<caret>: 1",
    ] {
        let (source, caret) = marked(input);
        assert_eq!(key_completion_context(&source, caret), None, "{input:?}");
    }
}

#[test]
fn schema_key_context_preserves_direct_siblings_and_edited_key_identity() {
    for input in [
        "items:\n  sample:\n    existing: 1\n    <caret>\n    after: 2\n  other: 3",
        "items:\n  sample:\n    existing: 1\n    ca<caret>ndidate: 9 # note\n    after: 2",
        "items:\n  sample:\n    existing: 1\n    ca<caret>ndidate\n    after: 2",
    ] {
        let (source, caret) = marked(input);
        let context = key_completion_context(&source, caret).unwrap();
        assert_eq!(context.mapping_path, ["items", "sample"], "{input}");
        assert_eq!(
            context.present_keys,
            [Cow::Borrowed("existing"), Cow::Borrowed("after")].into(),
            "{input}"
        );
        assert!(context.catalog_eligible);
    }
    let (source, caret) = marked("items:\n  sample:\n    <caret>");
    let context = key_completion_context(&source, caret).unwrap();
    assert_eq!(context.mapping_path, ["items", "sample"]);
    assert!(context.present_keys.is_empty());
}

#[test]
fn schema_quotes_are_literal_without_expanding_catalog_context() {
    let (source, caret) =
        marked("items:\n  'quoted name':\n    'O''Brien: old': 1\n    \"sa<caret>mple\": 2");
    let context = key_completion_context(&source, caret).unwrap();
    assert_eq!(context.mapping_path, ["items", "quoted name"]);
    assert_eq!(context.present_keys, [Cow::Borrowed("O'Brien: old")].into());
    assert_eq!(context.prefix, "sa");
    assert!(context.quoted);
    assert!(!context.catalog_eligible);
    assert_eq!(
        schema_key_completion_prefix("'O''Br'", 6).as_deref(),
        Some("O'Br")
    );
    assert!(schema_key_completion_prefix("new: ", 5).is_none());
}

#[test]
fn source_key_and_mapping_depth_limits_fail_closed() {
    let source = "x".repeat(MAX_SOURCE_BYTES + 1);
    assert!(key_completion_context(&source, 1).is_none());
    let source = "x".repeat(MAX_KEY_BYTES + 1);
    assert!(key_completion_context(&source, source.len()).is_none());
    let mut source = String::new();
    for depth in 0..MAX_MAPPING_DEPTH + 1 {
        source.push_str(&format!("{}key{depth}:\n", "  ".repeat(depth)));
    }
    source.push_str(&"  ".repeat(MAX_MAPPING_DEPTH + 1));
    assert!(key_completion_context(&source, source.len()).is_none());
}
