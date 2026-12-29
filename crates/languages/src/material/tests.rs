use super::*;

type Provider = fn(&str, usize) -> Option<MaterialValueContext>;

fn marked(input: &str) -> (String, usize) {
    let caret = input.find("<caret>").expect("caret marker");
    (input.replace("<caret>", ""), caret)
}

fn accepts(provider: Provider, input: &str, token: &str, prefix: &str, needs_quotes: bool) {
    let (source, caret) = marked(input);
    let context = provider(&source, caret).unwrap_or_else(|| panic!("{input:?}"));
    assert_eq!(&source[context.range.clone()], token, "{input:?}");
    assert_eq!(context.prefix, prefix, "{input:?}");
    assert_eq!(context.needs_quotes, needs_quotes, "{input:?}");
    assert!(context.range.start <= caret && caret <= context.range.end);
}

fn rejects(provider: Provider, inputs: &[&str]) {
    for input in inputs {
        let (source, caret) = marked(input);
        assert!(provider(&source, caret).is_none(), "{input:?}");
    }
}

#[test]
fn json_proves_direct_name_and_quotes_in_complete_or_probed_value() {
    let provider = crate::json::material_value_context;
    for (input, token, prefix, quotes) in [
        (r#"{"MATERIAL":"DI<caret>AMOND"}"#, "DIAMOND", "DI", false),
        (r#"{"Ma\u0074erial":"<caret>"}"#, "", "", false),
        (r#"{"material": <caret> }"#, "", "", true),
        (
            r#"{"material": di<caret>am, "other": 1}"#,
            "diam",
            "di",
            true,
        ),
        (
            r#"[{"nested":{"material": "st<caret>one"}}]"#,
            "stone",
            "st",
            false,
        ),
        (
            "\u{feff}{\"Имя\": {\"mAtErIaL\": \"dI<caret>rt\"}}\r\n",
            "dIrt",
            "dI",
            false,
        ),
    ] {
        accepts(provider, input, token, prefix, quotes);
    }
    rejects(
        provider,
        &[
            r#"{"material_other":"ST<caret>ONE"}"#,
            r#"{"thing.material":"ST<caret>ONE"}"#,
            r#"{"mater<caret>ial":"STONE"}"#,
            r#"{"name":"\"material\": <caret>"}"#,
            r#"{"material":["DI<caret>AMOND"]}"#,
            r#"{"material": "two wo<caret>rds"}"#,
            r#"{"material": "\u0044<caret>I"}"#,
            r#"{"material": 'DI<caret>'}"#,
            r#"{"material": "D<caret>I", "mate\u0072ial":"STONE"}"#,
            r#"{"g":{"material": "D<caret>I"}, "g": {}}"#,
            r#"{"material":"DI<caret>", "other": }"#,
            r#"{"material": /* ab<caret>c */ "STONE"}"#,
        ],
    );
}

#[test]
fn toml_uses_last_semantic_path_segment_and_preserves_quote_style() {
    let provider = crate::toml::material_value_context;
    for (input, token, prefix, quotes) in [
        ("MaTeRiAl = \"Di<caret>AMOND\"", "DiAMOND", "Di", false),
        ("material = 'st<caret>one' # keep", "stone", "st", false),
        ("material = <caret> # keep", "", "", true),
        ("material = di<caret>rt\nnext = 1", "dirt", "di", true),
        ("item.material = '<caret>'", "", "", false),
        ("item.\"ma\\u0074erial\" = \"di<caret>\"", "di", "di", false),
        (
            "[settings]\nmaterial = \"ST<caret>ONE\"\n[other]\nmaterial = 'dirt'",
            "STONE",
            "ST",
            false,
        ),
        (
            "items = [{material = \"Di<caret>rt\"}]",
            "Dirt",
            "Di",
            false,
        ),
    ] {
        accepts(provider, input, token, prefix, quotes);
    }
    rejects(
        provider,
        &[
            "material_other = \"ST<caret>ONE\"",
            "\"item.material\" = \"ST<caret>ONE\"",
            "material.group = \"ST<caret>ONE\"",
            "mater<caret>ial = \"STONE\"",
            "name = 'material = ST<caret>ONE'",
            "material = ['ST<caret>ONE']",
            "material = '''ST<caret>ONE'''",
            "material = \"two wo<caret>rds\"",
            "material = \"\\u0044<caret>I\"",
            "# material = ST<caret>ONE",
            "material = \"ST<caret>ONE\" # keep\nmaterial = \"DIRT\"",
            "item.material = \"ST<caret>ONE\"\n[item]\nmaterial = \"DIRT\"",
        ],
    );
}

#[test]
fn properties_reuses_logical_lines_and_matches_only_literal_key() {
    let provider = crate::properties::material_value_context;
    for (input, token, prefix) in [
        ("MaTeRiAl = Di<caret>AMOND\r\nnext=1", "DiAMOND", "Di"),
        ("material: <caret>", "", ""),
        ("material=<caret>", "", ""),
        ("material st<caret>one", "stone", "st"),
        (r#"ma\u0074erial: di<caret>rt"#, "dirt", "di"),
    ] {
        accepts(provider, input, token, prefix, false);
    }
    accepts(provider, r#"m\aterial: di<caret>rt"#, "dirt", "di", false);
    rejects(
        provider,
        &[
            "#material=ST<caret>ONE",
            "!material=ST<caret>ONE",
            "name=material=ST<caret>ONE",
            "material_other=ST<caret>ONE",
            "item.material=ST<caret>ONE",
            "\"material\"=ST<caret>ONE",
            "mater<caret>ial=STONE",
            "material<caret>",
            "material=ST<caret>ONE\nMATERIAL=DIRT",
            "material=ST<caret>ONE\nma\\u0074erial=DIRT",
            "material=ST<caret>ONE\\\n  SUFFIX",
            "other=\\\n material=DI<caret>RT",
            "material=DI\\u0052<caret>T",
            "material=two wo<caret>rds",
            "material=\"ST<caret>ONE\"",
            "material=ST<caret>ONE # part of value",
            "material=ST<caret>ONE\nother=\\uXXXX",
        ],
    );
}

#[test]
fn parser_contexts_bound_lengths_and_reject_broken_utf8_caret() {
    for provider in [
        crate::json::material_value_context as Provider,
        crate::toml::material_value_context,
        crate::properties::material_value_context,
    ] {
        let oversized = "x".repeat(crate::syntax::MAX_SOURCE_BYTES + 1);
        assert!(provider(&oversized, 0).is_none());
        assert!(provider("🦑", 1).is_none());
        assert!(provider("x", 2).is_none());
    }
    let long = "A".repeat(MAX_MATERIAL_BYTES + 1);
    let input = format!("{{\"material\":\"{long}\"}}");
    assert!(crate::json::material_value_context(&input, input.len() - 3).is_none());
}
