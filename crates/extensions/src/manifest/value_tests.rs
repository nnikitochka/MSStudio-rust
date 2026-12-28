use super::*;
use serde_json::{Value, json};

fn descriptor() -> Value {
    json!({
        "api_version": 1, "id": "test.values", "file": ["plugins", "Example", "config.yml"],
        "rules": [
            {"path":["items","*","count"], "constraint":{"type":"integer","min":-10,"max":99}},
            {"path":["items","specific","count"], "constraint":{"type":"integer","min":30,"max":99}},
            {"path":["items","*","enabled"], "constraint":{"type":"boolean"}},
            {"path":["items","*","name"], "constraint":{"type":"string"}},
            {"path":["items","*","ratio"], "constraint":{"type":"number","min":-10.0,"max":99.0}},
            {"path":["items","*","mode"], "constraint":{"type":"one_of","values":["fast","Careful"],"ignore_case":true}}
        ],
        "key_completions":[{"path":["items"],"source":"bukkit_materials"}],
        "value_completions":[
            {"path":["items","*","count"],"values":[-10,5,45]},
            {"path":["items","*","enabled"],"values":[true,false]},
            {"path":["items","*","name"],"values":["true","123","O'Brien: # пример 🙂",""]},
            {"path":["items","*","ratio"],"values":[1.25,-2.0,12]},
            {"path":["items","*","mode"],"values":["FAST","Careful"]}
        ]
    })
}

fn parse(value: &Value) -> Result<Manifest, &'static str> {
    Manifest::parse(&serde_json::to_vec(value).unwrap())
}

fn literals(manifest: &Manifest, path: &[&str]) -> Option<Vec<String>> {
    let path: Vec<_> = path.iter().map(|value| value.to_string()).collect();
    manifest.value_suggestions(&path).map(|values| {
        values
            .into_iter()
            .map(ScalarSuggestion::yaml_literal)
            .collect()
    })
}

#[test]
fn typed_suggestions_are_optional_and_all_matching_constraints_apply() {
    let mut value = descriptor();
    let manifest = parse(&value).unwrap();
    assert_eq!(
        literals(&manifest, &["items", "a", "count"]).unwrap(),
        ["-10", "5", "45"]
    );
    assert_eq!(
        literals(&manifest, &["items", "specific", "count"]).unwrap(),
        ["45"]
    );
    assert_eq!(
        literals(&manifest, &["items", "a", "enabled"]).unwrap(),
        ["true", "false"]
    );
    assert_eq!(
        literals(&manifest, &["items", "a", "name"]).unwrap(),
        ["'true'", "'123'", "'O''Brien: # пример 🙂'", "''"]
    );
    assert_eq!(
        literals(&manifest, &["items", "a", "ratio"]).unwrap(),
        ["1.25", "-2.0", "12"]
    );
    assert_eq!(
        literals(&manifest, &["items", "a", "mode"]).unwrap(),
        ["'FAST'", "'Careful'"]
    );
    assert!(literals(&manifest, &["other", "a", "count"]).is_none());
    assert!(manifest.key_completion(&["items".to_owned()]).is_some());

    value["value_completions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":["items","specific","count"],"values":[50]}));
    let manifest = parse(&value).unwrap();
    assert_eq!(
        literals(&manifest, &["items", "specific", "count"]).unwrap(),
        ["50"]
    );
    value.as_object_mut().unwrap().remove("value_completions");
    let manifest = parse(&value).unwrap();
    assert!(!manifest.has_value_completions());
    assert!(literals(&manifest, &["items", "a", "enabled"]).is_none());
}

#[test]
fn rejects_untyped_conflicting_duplicate_or_unbounded_suggestions() {
    for wrong in [
        json!(["5"]),
        json!([5.0]),
        json!([100]),
        json!([null]),
        json!([{}]),
        json!([5, 5]),
        json!([]),
        json!([9223372036854775808u64]),
    ] {
        let mut value = descriptor();
        value["value_completions"][0]["values"] = wrong;
        assert!(parse(&value).is_err(), "{value}");
    }
    let mut value = descriptor();
    value["value_completions"][0]["path"] = json!(["items", "*", "unknown"]);
    assert!(parse(&value).is_err());
    for name in ["x".repeat(257), "line\nfeed".to_owned()] {
        let mut value = descriptor();
        value["value_completions"][2]["values"] = json!([name]);
        assert!(parse(&value).is_err());
    }
    let mut value = descriptor();
    value["value_completions"][4]["values"] = json!(["unlisted"]);
    assert!(parse(&value).is_err());
}

#[test]
fn inserted_yaml_literals_parse_as_the_exact_declared_type_and_value() {
    use saphyr::{LoadableYamlNode, Yaml};
    let manifest = parse(&descriptor()).unwrap();
    for completion in &manifest.value_completions {
        let ValueCompletion::Static(completion) = completion else {
            panic!("expected static test fixture")
        };
        for value in &completion.values {
            let literal = value.yaml_literal();
            // In both block and flow shape the exact typed scalar survives,
            // including numeric-looking strings, '#', apostrophe and Unicode.
            for source in [
                format!("key: {literal} # keep"),
                format!("{{key: {literal}, other: 1}}"),
            ] {
                let documents = Yaml::load_from_str(&source).unwrap();
                let Yaml::Value(actual) = &documents[0]["key"] else {
                    panic!("expected scalar: {source}");
                };
                assert_eq!(actual, &value.scalar().unwrap(), "{source}");
            }
        }
    }
}

#[test]
fn accepted_unicode_suggestions_roundtrip_without_normalization() {
    use saphyr::{LoadableYamlNode, Yaml};
    for character in [
        '\u{feff}',
        '\u{fffe}',
        '\u{ffff}',
        '\u{2028}',
        '\u{2029}',
        '\u{1fffe}',
        '\u{10ffff}',
        '\u{fdd0}',
        '\u{00a0}',
    ] {
        let value = ScalarSuggestion::String(format!("a{character}b"));
        let Some(expected) = value.scalar() else {
            continue;
        };
        let literal = value.yaml_literal();
        let source = format!("key: {literal}");
        let documents = Yaml::load_from_str(&source)
            .unwrap_or_else(|error| panic!("U+{:04X}: {error}", character as u32));
        assert_eq!(
            documents[0]["key"],
            Yaml::Value(expected),
            "U+{:04X}",
            character as u32
        );
    }
}
