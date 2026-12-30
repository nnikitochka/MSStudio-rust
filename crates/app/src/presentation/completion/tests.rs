use super::*;

fn plugin(name: &str, id: Option<&str>) -> PluginJar {
    use crate::domain::projects::{PluginFileState, PluginManifest, PluginPlatform};
    PluginJar {
        relative_path: "plugins/renamed.jar".into(),
        file_state: PluginFileState::Jar,
        manifests: vec![PluginManifest {
            platform: PluginPlatform::Bukkit,
            name: name.into(),
            id: id.map(str::to_owned),
            main_class: "demo.Plugin".into(),
            version: None,
            api_version: None,
            description: None,
            website: None,
            bootstrapper: None,
            loader: None,
            authors: vec![],
            provides: vec![],
            dependencies: vec![],
        }],
    }
}

#[test]
fn generic_material_requires_proved_owner_without_installed_extension() {
    use msstudio_extensions::DisabledExtensions;
    let plugins = [
        plugin("ExamplePlugin", Some("example-id")),
        plugin("Other", None),
    ];
    let relative = Path::new("plugins/ExamplePlugin/nested/items.yml");
    let manifest = || {
        Manifest::parse(br#"{"api_version":1,"id":"dev.example","file":["plugins","example-id","config.yml"],"key_completions":[{"path":["items"],"source":"bukkit_materials","lowercase":true}]}"#).unwrap()
    };
    let mut registry = Registry::default();
    assert!(matches!(
        completion_provider(&registry, relative, Some(&plugins)),
        Some(CompletionProvider::MaterialValue)
    ));
    assert!(completion_provider(&registry, relative, None).is_none());
    for path in [
        "config.yml",
        "plugins/config.yml",
        "plugins/.paper-remapped/config.yml",
        "plugins/Unknown/config.yml",
    ] {
        assert!(
            completion_provider(&registry, Path::new(path), Some(&plugins)).is_none(),
            "{path}"
        );
    }
    let ambiguous = [plugin("ExamplePlugin", None), plugin("ExamplePlugin", None)];
    assert!(completion_provider(&registry, relative, Some(&ambiguous)).is_none());
    let mut multiple = plugin("ExamplePlugin", Some("common"));
    multiple
        .manifests
        .extend(plugin("Different", Some("common")).manifests);
    assert!(
        completion_provider(
            &registry,
            Path::new("plugins/common/config.yml"),
            Some(&[multiple])
        )
        .is_none()
    );
    registry.register(manifest()).unwrap();
    assert!(completion_provider(&registry, relative, Some(&plugins)).is_none());
    let target = Path::new("plugins/example-id/config.yml");
    let Some(CompletionProvider::Extension(active)) =
        completion_provider(&registry, target, Some(&plugins))
    else {
        panic!("exact active SDK manifest must win");
    };
    let provider = CompletionProvider::Extension(active);
    for key in ["material", "MATERIAL", "Material", "mAtErIaL"] {
        let text = format!("{key}: S");
        assert!(provider.plan(&text, text.len()).is_none());
    }
    let sdk = provider.plan("items:\n  DI", 11).unwrap();
    assert!(
        sdk.needs_colon
            && matches!(
                sdk.source,
                CompletionSource::Materials {
                    default_lowercase: true
                }
            )
    );
    assert!(matches!(
        completion_provider(
            &registry,
            Path::new("plugins/Other/config.yml"),
            Some(&plugins)
        ),
        Some(CompletionProvider::MaterialValue)
    ));
    let mut disabled = DisabledExtensions::default();
    disabled.set_enabled("dev.example", false).unwrap();
    let mut registry = Registry::for_startup(Some(&disabled));
    registry.register(manifest()).unwrap();
    assert!(completion_provider(&registry, target, Some(&plugins)).is_none());
    assert!(completion_provider(&registry, relative, Some(&plugins)).is_none());
    for key in ["material", "MATERIAL", "Material", "mAtErIaL"] {
        let text = format!("{key}: DiAM # keep");
        let value = CompletionProvider::MaterialValue.plan(&text, 12).unwrap();
        assert!(
            !value.needs_colon
                && matches!(
                    value.source,
                    CompletionSource::Materials {
                        default_lowercase: false
                    }
                )
        );
        assert_eq!(value.range, 10..14);
        assert_eq!(value.prefix, "Di");
    }
}

#[test]
fn dynamic_catalog_key_value_and_adaptive_material_filter_keep_exact_semantics() {
    let manifest = Manifest::parse(br#"{
        "api_version":1,"id":"dev.catalog","file":["plugins","ExamplePlugin","config.yml"],
        "rules":[{"path":["items","*","name"],"constraint":{"type":"string"}},
            {"path":["items","exact","name"],"constraint":{"type":"one_of","values":["DIAMOND","stone"]}},
            {"path":["sound"],"constraint":{"type":"string"}}],
        "key_completions":[{"path":["sounds"],"source":"minecraft_sounds"}],
        "value_completions":[{"path":["items","*","name"],"source":"bukkit_materials","lowercase":true},
            {"path":["sound"],"source":"minecraft_sounds"}]
    }"#).unwrap();
    let provider = CompletionProvider::Extension(&manifest);
    assert!(provider.uses_catalog() && provider.uses_minecraft_sounds());
    let text = "items: {exact: {name: di}}";
    let caret = text.find("di}").unwrap() + 2;
    let plan = provider.plan(text, caret).unwrap();
    let CompletionSource::Catalog {
        source,
        filter,
        default_lowercase,
    } = plan.source
    else {
        panic!("catalog")
    };
    let mut items = CompletionItems {
        range: plan.range,
        prefix: plan.prefix,
        needs_colon: plan.needs_colon,
        case: CompletionCase::FollowLastAsciiLetter { default_lowercase },
        candidates: dynamic_candidates(
            vec!["DIAMOND".into(), "STONE".into(), "LEGACY_STONE".into()],
            source,
            filter.as_ref(),
        ),
    };
    assert!(items.matching_indices().is_empty());
    items.prefix = "DI".into();
    assert_eq!(items.matching_indices(), [0]);
    assert_eq!(items.replacement(0, caret, false).unwrap().1, "'DIAMOND'");
    items.prefix = "st".into();
    assert_eq!(items.matching_indices(), [1]);
    assert_eq!(items.replacement(1, caret, true).unwrap().1, "'stone'");
    items.prefix = "ST".into();
    assert!(items.matching_indices().is_empty());

    for (text, caret, value) in [
        ("sounds:\n  minecraft:en", 22, false),
        ("sound: minecraft:en", 19, true),
    ] {
        let caret = caret.min(text.len());
        let plan = provider
            .plan(text, caret)
            .unwrap_or_else(|| panic!("{text}"));
        let CompletionSource::Catalog { source, filter, .. } = plan.source else {
            panic!("sound source")
        };
        assert_eq!(source, CatalogSource::MinecraftSounds);
        let mut items = CompletionItems {
            range: plan.range,
            prefix: plan.prefix,
            needs_colon: plan.needs_colon,
            case: CompletionCase::Preserve,
            candidates: dynamic_candidates(
                vec!["minecraft:entity.generic.eat".into()],
                source,
                filter.as_ref(),
            ),
        };
        items.prefix = "MINECRAFT:EN".into();
        assert_eq!(items.matching_indices(), [0]);
        let expected = if value {
            "'minecraft:entity.generic.eat'"
        } else {
            "minecraft:entity.generic.eat: "
        };
        assert_eq!(items.replacement(0, caret, false).unwrap().1, expected);
        assert_eq!(
            items.display_name(0).as_deref(),
            Some("minecraft:entity.generic.eat")
        );
    }
    let api = CatalogPin(Arc::new(BuildArtifacts::incomplete()));
    assert_eq!(api, api.clone());
    assert_ne!(api, CatalogPin(Arc::new(BuildArtifacts::incomplete())));
}

#[test]
fn explicit_scalar_completion_uses_exact_path_and_typed_replacements() {
    let manifest = Manifest::parse(r#"{
        "api_version":1,"id":"dev.static","file":["plugins","ExamplePlugin","config.yml"],
        "rules":[{"path":["items","*","name"],"constraint":{"type":"string"}},
            {"path":["items","*","enabled"],"constraint":{"type":"boolean"}},
            {"path":["items","*","unlisted"],"constraint":{"type":"boolean"}}],
        "key_completions":[{"path":["items"],"source":"bukkit_materials"}],
        "value_completions":[{"path":["items","*","name"],"values":["true","O'Brien: # keep", "", "Привет 🙂"]},
            {"path":["items","*","enabled"],"values":[true,false]}]
    }"#.as_bytes()).unwrap();
    let provider = CompletionProvider::Extension(&manifest);
    let text = "items: {sword: {name: 'truXYZ', enabled: false}}";
    let caret = text.find("truXYZ").unwrap() + 3;
    let plan = provider.plan(text, caret).unwrap();
    let CompletionSource::StaticValues(values) = plan.source else {
        panic!("static source must not resolve materials");
    };
    let mut items = CompletionItems {
        range: plan.range,
        needs_colon: plan.needs_colon,
        candidates: values.into_iter().map(CompletionCandidate::from).collect(),
        prefix: plan.prefix,
        case: CompletionCase::Preserve,
    };
    assert_eq!(items.matching_indices(), [0]);
    assert_eq!(items.display_name(0).as_deref(), Some("true"));
    for tab in [true, false] {
        let (range, literal) = items.replacement(0, caret, tab).unwrap();
        assert_eq!(&text[range], "'truXYZ'");
        assert_eq!(literal, "'true'");
    }
    items.prefix = "Пр".to_owned();
    assert_eq!(items.matching_indices(), [3]);
    assert_eq!(items.matching_fragments(3), [0..4]);
    items.prefix = String::new();
    assert_eq!(
        items.replacement(1, caret, false).unwrap().1,
        "'O''Brien: # keep'"
    );
    assert_eq!(items.display_name(2).as_deref(), Some("''"));
    assert_eq!(items.replacement(2, caret, true).unwrap().1, "''");
    let text = "items: {sword: {enabled: 'tr'}}";
    let caret = text.find("tr'").unwrap() + 2;
    let plan = provider.plan(text, caret).unwrap();
    let CompletionSource::StaticValues(values) = plan.source else {
        panic!()
    };
    let items = CompletionItems {
        range: plan.range,
        prefix: plan.prefix,
        needs_colon: false,
        case: CompletionCase::Preserve,
        candidates: values.into_iter().map(CompletionCandidate::from).collect(),
    };
    let (range, literal) = items.replacement(0, caret, false).unwrap();
    assert_eq!(&text[range], "'tr'");
    assert_eq!(literal, "true");
    for text in [
        "items: {sword: {unlisted: tr}}",
        "other: {sword: {name: tr}}",
    ] {
        let caret = text.find("tr").unwrap() + 2;
        assert!(provider.plan(text, caret).is_none());
    }
    let text = "items:\n  DI";
    assert!(matches!(
        provider.plan(text, text.len()).unwrap().source,
        CompletionSource::Materials { .. }
    ));
}

#[test]
fn material_names_keep_canonical_catalog_and_use_last_letter_or_sdk_default() {
    let values = ["BRICK", "BRICKS", "LEGACY_BRICK", "STONE"]
        .map(str::to_owned)
        .to_vec();
    let mut items = CompletionItems {
        candidates: catalog_candidates(values),
        range: 0..2,
        needs_colon: true,
        prefix: String::new(),
        case: CompletionCase::FollowLastAsciiLetter {
            default_lowercase: true,
        },
    };
    for default_lowercase in [false, true] {
        items.case = CompletionCase::FollowLastAsciiLetter { default_lowercase };
        let default = if default_lowercase { "brick" } else { "BRICK" };
        for (prefix, expected) in [
            ("", default),
            ("_2", default),
            ("br", "brick"),
            ("BR", "BRICK"),
            ("bR", "BRICK"),
            ("Br", "brick"),
            ("bR_2", "BRICK"),
            ("Br_2", "brick"),
            ("_2B", "BRICK"),
            ("_2b", "brick"),
        ] {
            items.prefix = prefix.into();
            assert_eq!(items.display_name(0).as_deref(), Some(expected), "{prefix}");
            assert_eq!(
                items
                    .candidates
                    .iter()
                    .map(|candidate| candidate.name.as_str())
                    .collect::<Vec<_>>(),
                ["BRICK", "BRICKS", "STONE"]
            );
        }
        for prefix in ["br", "BR", "bR", "Br"] {
            items.prefix = prefix.into();
            assert_eq!(items.matching_indices(), [0, 1]);
            assert_eq!(
                items.matching_fragments(0),
                std::iter::once(0..2).collect::<Vec<_>>()
            );
        }
    }
    assert_eq!(items.display_name(99), None);
    assert!(
        items
            .candidates
            .iter()
            .all(|candidate| candidate.right_text.is_none())
    );
    // Любой другой источник оставляет собственный регистр неизменным.
    items.case = CompletionCase::Preserve;
    items.prefix = "br".into();
    assert_eq!(items.display_name(0).as_deref(), Some("BRICK"));
}
#[test]
fn completion_ranks_prefixes_before_parts_and_highlights_separate_fragments() {
    let mut items = CompletionItems {
        candidates: [
            "dark_oak",
            "diamond_block",
            "block_diamond",
            "diamond_boots",
            "stone",
        ]
        .map(CompletionCandidate::from)
        .into_iter()
        .collect(),
        range: 0..3,
        needs_colon: true,
        prefix: "DIA".into(),
        case: CompletionCase::Preserve,
    };
    assert_eq!(items.matching_indices(), [1, 3, 2]);
    assert_eq!(
        items.matching_fragments(2),
        std::iter::once(6..9).collect::<Vec<_>>()
    );
    items.prefix = "di_b".into();
    assert_eq!(items.matching_indices(), [1, 3]);
    assert_eq!(items.matching_fragments(1), [0..2, 7..9]);
    assert!(items.matching_fragments(4).is_empty());
    items.prefix = "db".into();
    assert_eq!(items.matching_fragments(1), [0..1, 8..9]);
    items.prefix = "dmd".into();
    assert!(items.matching_indices().is_empty());

    let mut parts = Vec::new();
    assert_eq!(match_text("a_bx_bc", "abc", Some(&mut parts)), Some((3, 4)));
    assert_eq!(parts, [0..1, 5..7]);
}

#[test]
fn only_key_edit_and_horizontal_caret_changes_keep_the_session() {
    let before = "items:\n  dia:\n    value: 1\n";
    let after = "items:\n  diam:\n    value: 1\n";
    assert_eq!(
        updated_key(before, after, 9..12, 13),
        Some((9..13, "diam".into()))
    );
    assert_eq!(
        updated_key(after, before, 9..13, 12),
        Some((9..12, "dia".into()))
    );
    assert_eq!(
        updated_key(before, before, 9..12, 10),
        Some((9..12, "d".into()))
    );
    assert_eq!(updated_key(before, after, 9..12, 3), None);
    assert_eq!(
        updated_key(before, "items:\n  diam:\n    value: 2\n", 9..12, 13),
        None
    );
    assert_eq!(
        updated_key(before, "items:\n  dia-:\n    value: 1\n", 9..12, 13),
        None
    );
}

#[test]
fn material_plans_use_confirmed_context_in_each_config_format() {
    for (kind, with_cursor, prefix, quote) in [
        (FileKind::Yaml, "Material: di|", "di", false),
        (FileKind::Hocon, "item.MATERIAL = \"DI|RT\"", "DI", false),
        (FileKind::Json, r#"{"material": DI|RT}"#, "DI", true),
        (FileKind::Toml, "material = |", "", true),
        (FileKind::Properties, "Material=di|rt\n", "di", false),
    ] {
        let caret = with_cursor.find('|').unwrap();
        let text = with_cursor.replacen('|', "", 1);
        let plan = material_plan(kind, &text, caret).expect(with_cursor);
        assert_eq!(plan.prefix, prefix);
        assert_eq!(plan.needs_quotes, quote);
        let mut candidate = CompletionCandidate::from("DIAMOND");
        if quote {
            candidate.insertion = CandidateInsertion::QuotedMaterial;
        }
        let range = plan.range.clone();
        let items = CompletionItems {
            range: plan.range,
            needs_colon: plan.needs_colon,
            candidates: vec![candidate],
            prefix: plan.prefix,
            case: CompletionCase::FollowLastAsciiLetter {
                default_lowercase: false,
            },
        };
        let expected = if prefix == "di" { "diamond" } else { "DIAMOND" };
        for replace_suffix in [false, true] {
            let (replaced, inserted) = items.replacement(0, caret, replace_suffix).unwrap();
            if quote {
                assert_eq!(replaced, range);
                assert_eq!(inserted, format!("\"{expected}\""));
            } else {
                assert_eq!(inserted, expected);
                let mut applied = text.clone();
                applied.replace_range(replaced, &inserted);
                assert_eq!(applied.matches('"').count(), text.matches('"').count());
            }
        }
    }
}

#[test]
fn schema_completion_lists_only_available_named_components_of_this_mapping() {
    let manifest = Manifest::parse(
        br#"{
        "api_version":1,"id":"dev.components","file":["plugins","ExamplePlugin","config.yml"],
        "rules":[
            {"path":["items","*","size"],"constraint":{"type":"integer","min":1,"max":64}},
            {"path":["items","*","action"],"constraint":{"type":"mapping"}},
            {"path":["items","*","action","time"],"constraint":{"type":"number","min":0,"max":9}},
            {"path":["items","special","action"],"constraint":{"type":"mapping"}},
            {"path":["items","special","label"],"constraint":{"type":"string"}},
            {"path":["items","*","*"],"constraint":{"type":"string"}},
            {"path":["default","size"],"constraint":{"type":"integer","min":1,"max":64}}
        ],
        "key_completions":[{"path":["items"],"source":"bukkit_materials"}]
    }"#,
    )
    .unwrap();
    let provider = CompletionProvider::Extension(&manifest);
    for (text, expected) in [
        ("items:\n  ordinary:\n    |", &["size", "action"][..]),
        ("items:\n  special:\n    |", &["size", "action", "label"]),
        (
            "items:\n  special:\n    'size': 1\n    |",
            &["action", "label"],
        ),
        ("items:\n  special:\n    action:\n      |", &["time"]),
        ("default:\n  |", &["size"]),
        (
            "items:\n  special:\n    si|ze: 1 # keep",
            &["size", "action", "label"],
        ),
    ] {
        let caret = text.find('|').unwrap();
        let text = text.replace('|', "");
        let plan = provider.plan(&text, caret).unwrap();
        let CompletionSource::DeclaredKeys(keys) = plan.source else {
            panic!("declared schema source");
        };
        assert_eq!(keys, expected, "{text}");
        let items = CompletionItems::declared_keys(plan.range, plan.prefix, plan.needs_colon, keys);
        let index = items.matching_indices()[0];
        let (range, replacement) = items.replacement(index, caret, false).unwrap();
        if text.contains("# keep") {
            assert_eq!(&text[range], "size");
            assert_eq!(replacement, "size");
        } else {
            assert_eq!(range, caret..caret);
            assert_eq!(replacement, format!("{}: ", expected[0]));
        }
    }
    let text = "items:\n  ";
    assert!(matches!(
        provider.plan(text, text.len()).unwrap().source,
        CompletionSource::Materials { .. }
    ));
    for text in [
        "unrelated:\n  ordinary:\n    ",
        "items:\n  'quoted': 1\n  ",
        "items:\n  ordinary: invalid\n    ",
        "items:\n  ordinary:\n    action: 1\n    size: 2\n    ",
    ] {
        assert!(provider.plan(text, text.len()).is_none(), "{text:?}");
    }
}

#[test]
fn declared_keys_quote_exact_names_and_replace_whole_token() {
    let manifest = Manifest::parse(
        br#"{
        "api_version":1,"id":"dev.keys","file":["plugins","ExamplePlugin","config.yml"],
        "rules":[
            {"path":["parent","true"],"constraint":{"type":"boolean"}},
            {"path":["parent","O'Brien: # note"],"constraint":{"type":"string"}},
            {"path":["parent","42"],"constraint":{"type":"string"}},
            {"path":["parent","ON"],"constraint":{"type":"string"}}
        ]
    }"#,
    )
    .unwrap();
    let provider = CompletionProvider::Extension(&manifest);
    for (marked, expected) in [
        ("parent:\n  tr|ails", "parent:\n  'true': "),
        ("parent:\n  4|2suffix", "parent:\n  '42': "),
        ("parent:\n  o|nvalue", "parent:\n  'ON': "),
        (
            "parent:\n  \"O'B|ad\": 9 # preserve",
            "parent:\n  'O''Brien: # note': 9 # preserve",
        ),
    ] {
        let caret = marked.find('|').unwrap();
        let mut text = marked.replace('|', "");
        let plan = provider.plan(&text, caret).unwrap();
        let CompletionSource::DeclaredKeys(keys) = plan.source else {
            panic!("declared schema source");
        };
        let items = CompletionItems::declared_keys(plan.range, plan.prefix, plan.needs_colon, keys);
        let index = items.matching_indices()[0];
        let (range, insertion) = items.replacement(index, caret, false).unwrap();
        text.replace_range(range, &insertion);
        assert_eq!(text, expected);
    }
}

#[test]
fn hocon_lookup_quotes_empty_and_control_names_for_display_and_insertion() {
    let items = CompletionItems {
        range: 3..4,
        needs_colon: false,
        candidates: ["", "key\nname"]
            .into_iter()
            .map(|name| CompletionCandidate {
                name: name.into(),
                right_text: None,
                insertion: CandidateInsertion::HoconPath { quoted: false },
            })
            .collect(),
        prefix: "key".into(),
        case: CompletionCase::Preserve,
    };
    assert_eq!(items.display_name(0).as_deref(), Some("\"\""));
    assert_eq!(items.display_name(1).as_deref(), Some("\"key\\nname\""));
    assert_eq!(items.matching_indices(), [1]);
    assert!(items.matching_fragments(1).is_empty());
    assert_eq!(
        items.replacement(1, 4, false),
        Some((3..4, "\"key\\nname\"".into()))
    );
}

#[cfg(any(target_os = "linux", windows))]
mod hocon_lookup {
    use super::*;
    use crate::{domain::projects::WatchScope, project_io::fixtures::EditingFixture};
    use std::{fs, time::Instant};

    fn caret(fixture: &mut EditingFixture, byte: usize) {
        let (mut batch, _) = fixture.state.editor_input_target().unwrap();
        batch.commands = vec![EditorInput::SetCaret {
            byte,
            extend: false,
        }];
        assert!(
            fixture
                .state
                .apply_editor_batch(batch, Instant::now())
                .error
                .is_none()
        );
    }

    fn ready(request: CompletionRequest, fixture: &EditingFixture) -> CompletionItems {
        match request.resolve(Ok(fixture.repo.clone())) {
            CompletionOutcome::Ready(items) => items,
            _ => panic!("ожидалось подтверждённое автодополнение HOCON"),
        }
    }

    #[test]
    fn intrinsic_lookup_reads_the_bound_include_and_replaces_only_the_active_path() {
        let source = "include \"dep.conf\"\nserver.local=1\nref=${?server.poRT[]}, after=42\n";
        let mut f = EditingFixture::for_file("root.conf", source);
        fs::write(f.root.join("dep.conf"), "server { port=25565, pool=2 }\n").unwrap();
        fs::write(f.root.join("unrelated.conf"), "server.power=1\n").unwrap();
        caret(&mut f, source.find("poRT").unwrap() + 2);
        let request = f
            .state
            .completion_request(false)
            .expect("не зависит от расширений и ядра");
        let target = request.target.clone();
        let items = ready(request, &f);
        let shown = items
            .matching_indices()
            .into_iter()
            .map(|i| items.candidates[i].name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(shown, ["pool", "port"]);
        assert!(!items.candidates.iter().any(|c| c.name == "power"));
        let index = items
            .candidates
            .iter()
            .position(|c| c.name == "port")
            .unwrap();
        let enter = items.replacement(index, target.caret, false).unwrap();
        let tab = items.replacement(index, target.caret, true).unwrap();
        assert_eq!(enter, tab);
        assert_eq!(&source[enter.0.clone()], "poRT");
        let feedback = f
            .state
            .apply_editor_batch(target.edit(enter.0, enter.1), Instant::now());
        assert!(feedback.text_changed);
        assert_eq!(
            &*f.state.workspace.document(f.file).unwrap().text,
            &source.replace("poRT", "port")
        );
        assert!(!f.state.completion_current(&target));
    }

    #[test]
    fn incremental_lookup_preserves_snapshot_except_on_a_changed_parent_or_dependency() {
        let source = "server { port=1, pool=2 }\nref=${server.po}\n";
        let mut f = EditingFixture::for_file("root.conf", source);
        caret(&mut f, source.rfind("po").unwrap() + 2);
        let request = f.state.completion_request(false).unwrap();
        let target = request.target.clone();
        let before = f.state.completion_snapshot(&target).unwrap();
        let mut items = match request.resolve(Err(
            crate::domain::projects::ProjectError::StorageUnavailable,
        )) {
            CompletionOutcome::Ready(items) => items,
            _ => panic!("локальная подстановка не должна требовать чтения каталога проектов"),
        };
        let scope = WatchScope {
            project: target.project,
            binding: target.binding.clone(),
        };
        f.state
            .hocon_files_changed(&scope, Some(&[PathBuf::from("root.conf")]));
        assert!(
            f.state.completion_current(&target),
            "собственное автосохранение не закрывает lookup"
        );
        let (mut batch, _) = f.state.editor_input_target().unwrap();
        batch.commands = vec![EditorInput::Type("r".into())];
        assert!(
            f.state
                .apply_editor_batch(batch, Instant::now())
                .text_changed
        );
        let target = f
            .state
            .refresh_completion(&target, &before, &mut items)
            .unwrap();
        assert_eq!(items.prefix, "por");
        assert_eq!(items.matching_indices().len(), 1);
        assert_eq!(items.candidates[items.matching_indices()[0]].name, "port");
        assert!(f.state.completion_current(&target));
        f.state
            .hocon_files_changed(&scope, Some(&[PathBuf::from("other.conf")]));
        assert!(!f.state.completion_current(&target));
    }

    #[test]
    fn explicit_lookup_has_no_substitution_context_in_strings_comments_or_other_formats() {
        for (name, marked) in [
            ("root.conf", "key=1\n# ${ke|}"),
            ("root.conf", "key=1\nvalue=\"${ke|}\""),
            ("root.conf", "key=1\nvalue=${key}, after=ke|"),
            ("root.yml", "key: 1\nvalue: ${ke|}"),
        ] {
            let byte = marked.find('|').unwrap();
            let mut f = EditingFixture::for_file(name, &marked.replacen('|', "", 1));
            caret(&mut f, byte);
            if let Some(request) = f.state.completion_request(false) {
                assert!(
                    matches!(
                        request.resolve(Ok(f.repo.clone())),
                        CompletionOutcome::NoContext
                    ),
                    "{marked}"
                );
            }
        }
    }
}
