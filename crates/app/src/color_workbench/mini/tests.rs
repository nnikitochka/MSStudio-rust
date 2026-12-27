use super::*;

#[test]
fn nested_event_survives_current_and_legacy_json_without_execution() {
    for target in [JsonTarget::Current, JsonTarget::Legacy] {
        let parsed = analyse(
            "<b><hover:show_text:'<green>Ключ: \\'ok\\'</green>'><click:run_command:'/x test'>А</click></hover>Б</b>",
            &[],
            target,
        );
        assert_eq!(parsed.text, "АБ");
        assert!(parsed.issues.is_empty(), "{:?}", parsed.issues);
        assert!(parsed.runs[0].style.bold);
        assert_eq!(
            parsed.runs[0].events.hover.as_ref().unwrap().preview(),
            "Ключ: 'ok'"
        );
        let value: Value = serde_json::from_str(&parsed.json(target).unwrap()).unwrap();
        let result = &value["extra"][0];
        if target == JsonTarget::Legacy {
            assert_eq!(result["clickEvent"]["value"], "/x test");
        } else {
            assert_eq!(result["click_event"]["command"], "/x test");
            assert!(result["hover_event"]["value"]["extra"].is_array());
        }
        assert!(parsed.runs.last().unwrap().events.click.is_none());
    }
}

#[test]
fn placeholder_cycle_does_not_expand_forever_and_parsed_markup_is_inlined() {
    let params = [
        Placeholder {
            name: "name".into(),
            value: "<bold>Ира".into(),
        },
        Placeholder {
            name: "cycle".into(),
            value: "<cycle>".into(),
        },
    ];
    let parsed = analyse("<name>!</bold> <cycle>", &params, JsonTarget::Current);
    assert_eq!(parsed.text, "Ира! <cycle>");
    assert!(parsed.runs[0].style.bold);
    assert_eq!(&parsed.text[parsed.runs[0].range.clone()], "Ира!");
    assert!(!parsed.runs.last().unwrap().style.bold);
    assert_eq!(parsed.issues, [Issue::RecursivePlaceholder]);
    assert!(parsed.json(JsonTarget::Current).is_none());
}

#[test]
fn escaped_literal_tag_and_invalid_argument_are_preserved() {
    let parsed = analyse(
        "\\<red> <hover:show_text:'missing>",
        &[],
        JsonTarget::Current,
    );
    assert_eq!(parsed.text, "<red> <hover:show_text:'missing>");
    assert_eq!(parsed.issues, [Issue::InvalidArgument]);
    assert!(parsed.json(JsonTarget::Current).is_none());
    let literal = analyse(
        r"\<red> \<hover:show_text:'missing>",
        &[],
        JsonTarget::Current,
    );
    assert!(literal.issues.is_empty());
    assert!(literal.json(JsonTarget::Current).is_some());
}

#[test]
fn hover_cycle_reuses_outer_placeholder_visiting_path() {
    let placeholders = [Placeholder {
        name: "loop".into(),
        value: "<hover:show_text:'<loop>'>x</hover>".into(),
    }];
    let parsed = analyse("<loop>", &placeholders, JsonTarget::Current);
    assert!(parsed.issues.contains(&Issue::RecursivePlaceholder));
    assert!(!parsed.issues.contains(&Issue::Limit));
    assert!(parsed.json(JsonTarget::Current).is_none());
}

#[test]
fn sibling_hovers_share_expansion_and_byte_budgets() {
    let mut placeholders = [Placeholder {
        name: "p".into(),
        value: "x".into(),
    }];
    let block = format!(
        "<hover:show_text:'{}'>x</hover>",
        "<p>".repeat(MAX_EXPANSIONS / 2)
    );
    let within = analyse(&block.repeat(2), &placeholders, JsonTarget::Current);
    assert!(within.issues.is_empty(), "{:?}", within.issues);
    assert!(within.json(JsonTarget::Current).is_some());
    let over = analyse(&block.repeat(3), &placeholders, JsonTarget::Current);
    assert_eq!(over.issues, [Issue::Limit]);
    assert!(over.text.is_empty());
    assert!(over.json(JsonTarget::Current).is_none());

    placeholders[0].value = "x".repeat(MAX_PLACEHOLDER_VALUE);
    let bytes = format!("<hover:show_text:'{}'>x</hover>", "<p>".repeat(20));
    assert!(
        analyse(&bytes, &placeholders, JsonTarget::Current)
            .issues
            .is_empty()
    );
    let over = analyse(&bytes.repeat(2), &placeholders, JsonTarget::Current);
    assert_eq!(over.issues, [Issue::Limit]);
    assert!(over.json(JsonTarget::Current).is_none());
}

#[test]
fn invalid_or_unsupported_markup_never_exports_partial_json() {
    let target = JsonTarget::Current;
    for (source, issue) in [
        ("<bold:nonsense>x</bold>", Issue::InvalidArgument),
        ("<gradient:no-such-color:blue>abc", Issue::InvalidArgument),
        ("<#badhex>x", Issue::InvalidArgument),
        ("<click:no-such-action:value>x", Issue::InvalidArgument),
        (
            "<hover:show_item:'bad/namespace:item'>x",
            Issue::InvalidArgument,
        ),
        ("<keybind:>x", Issue::InvalidArgument),
        ("<not-a-tag>x", Issue::UnsupportedTag),
        ("<nbt:block:path:data>", Issue::UnsupportedTag),
    ] {
        let parsed = analyse(source, &[], target);
        assert!(
            parsed.issues.contains(&issue),
            "{source}: {:?}",
            parsed.issues
        );
        assert_eq!(parsed.text, source);
        assert!(parsed.json(target).is_none(), "{source}");
    }
    let valid = analyse(
        "<red>A<bold>B</bold><!italic>C</!italic></red>",
        &[],
        target,
    );
    assert_eq!(valid.text, "ABC");
    assert!(valid.issues.is_empty(), "{:?}", valid.issues);
    assert!(valid.json(target).is_some());
}

#[test]
fn translates_rich_parameters_and_serializes_uuid_per_target() {
    for target in [JsonTarget::Current, JsonTarget::Legacy] {
        let translated = analyse("<translate:chat.type.text:'<red>X</red>':Y>", &[], target);
        assert!(translated.issues.is_empty(), "{:?}", translated.issues);
        let value: Value = serde_json::from_str(&translated.json(target).unwrap()).unwrap();
        let component = &value["extra"][0];
        assert_eq!(component["translate"], "chat.type.text");
        assert_eq!(component["with"][0]["extra"][0]["text"], "X");
        assert_eq!(component["with"][0]["extra"][0]["color"], "#ff5555");
        assert_eq!(component["with"][1]["extra"][0]["text"], "Y");

        let entity = analyse(
            "<hover:show_entity:player:ffffffff-0000-0001-8000-000000000002:'<b>Имя</b>'>x</hover>",
            &[],
            target,
        );
        assert!(entity.issues.is_empty(), "{:?}", entity.issues);
        let value: Value = serde_json::from_str(&entity.json(target).unwrap()).unwrap();
        let component = &value["extra"][0];
        if target == JsonTarget::Legacy {
            assert_eq!(
                component["hoverEvent"]["contents"]["id"],
                "ffffffff-0000-0001-8000-000000000002"
            );
            assert_eq!(
                component["hoverEvent"]["contents"]["type"],
                "minecraft:player"
            );
        } else {
            assert_eq!(
                component["hover_event"]["uuid"],
                json!([-1, 1, i32::MIN, 2])
            );
            assert_eq!(component["hover_event"]["id"], "minecraft:player");
        }
    }
}
