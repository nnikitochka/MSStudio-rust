use crate::folding::StickyIndex;
use crate::{hocon, json, properties, script, toml, yaml};

fn descriptions(source: &str, index: &StickyIndex) -> Vec<String> {
    index
        .scopes()
        .iter()
        .map(|scope| {
            source[scope.range()]
                .lines()
                .next()
                .unwrap()
                .trim()
                .to_owned()
        })
        .collect()
}

#[test]
fn supported_formats_prove_actual_groups_without_root_or_flat_keys() {
    let yaml = "messages:\r\n  warmup:\r\n    one: x\r\n    two: y\r\n    three: z\r\n    four: a\r\noutside: false\r\n";
    let result = yaml::analyze(yaml);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert_eq!(
        descriptions(yaml, result.sticky_scopes()),
        ["messages:", "warmup:"]
    );
    for scope in result.sticky_scopes().scopes() {
        assert!(yaml[scope.range()].ends_with("four: a"));
    }

    let json = "{\n  \"object\":\n  {\n    \"items\": [\n      1,\n      2,\n      3,\n      4\n    ]\n  }\n}";
    let result = json::analyze(json);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert_eq!(
        descriptions(json, result.sticky_scopes()),
        ["\"object\":", "\"items\": ["]
    );

    let toml = "[server]\nport=42\nhost='local'\nname='test'\nlist=[\n  1,\n  2,\n  3,\n  4,\n]\n[[nodes]]\na=1\nb=2\nc=3\nd=4\n";
    let result = toml::analyze(toml);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert_eq!(
        descriptions(toml, result.sticky_scopes()),
        ["[server]", "list=[", "[[nodes]]"]
    );

    let hocon = "server {\n  nested = [\n    1,\n    2,\n    3,\n    4\n  ]\n}\n";
    let result = hocon::analyze(hocon);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert_eq!(
        descriptions(hocon, result.sticky_scopes()),
        ["server {", "nested = ["]
    );

    assert!(
        properties::analyze("a.b=1\na.c=2\na.d=3\na.f=4\n")
            .sticky_scopes()
            .scopes()
            .is_empty()
    );
    assert!(
        script::analyze(
            "if true; then\n  echo one\n  echo two\n  echo three\nfi\n",
            script::ScriptKind::Shell
        )
        .sticky_scopes()
        .scopes()
        .is_empty()
    );
}

#[test]
fn visual_markers_survive_pending_body_edit_without_certifying_new_structure() {
    let before = "root:\n  first: alpha\n  second: beta\n  third: gamma\n  fourth: delta\n";
    let original = yaml::analyze(before);
    let after = before.replace("beta", "beta123");
    let at = before.find("beta").unwrap() + 4;
    let projected = original
        .sticky_scopes()
        .project(before, &after, at, at, at + 3);
    assert_eq!(descriptions(&after, &projected), ["root:"]);
    assert_eq!(
        projected.scopes()[0].range().end,
        original.sticky_scopes().scopes()[0].range().end + 3
    );
    let renamed = before.replace("root:", "other:");
    assert!(
        original
            .sticky_scopes()
            .project(before, &renamed, 0, 4, 5)
            .scopes()
            .is_empty()
    );
}
