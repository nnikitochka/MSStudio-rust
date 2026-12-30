use super::*;
use crate::hocon::HoconDiagnosticKind;
use std::collections::BTreeMap;

fn target<'a>(
    analysis: &'a HoconAnalysis,
    source: &str,
    spelling: &str,
) -> Option<(Option<&'a Path>, Range<usize>)> {
    let point = source.rfind(spelling)?;
    let target = analysis
        .reference_targets()
        .iter()
        .find(|t| t.source().contains(&point))?;
    Some((analysis.reference_document(target), target.declaration()))
}

fn check(root: &str, text: &str, files: &[(&str, &str)]) -> HoconAnalysis {
    analyze(Path::new(root), text, |path, _| {
        files
            .iter()
            .find(|(name, _)| Path::new(name) == path)
            .map_or(Load::Missing, |(_, s)| Load::Text(Arc::from(*s)))
    })
}

fn missing(analysis: &HoconAnalysis) -> Vec<Range<usize>> {
    analysis
        .diagnostics
        .iter()
        .filter(|d| d.kind == HoconDiagnosticKind::UnresolvedReference)
        .map(|d| d.range.clone())
        .collect()
}

#[test]
fn explicit_file_uses_assembly_working_directory_unqualified_include_uses_document_parent() {
    let text = "include required(file(\"./plugins/demo/common.conf\"))\ninclude \"sibling.conf\"\nx=${offered}\ny=${rule.actions}\nz=${absent}";
    let common = "# unicode: мир\nrule {\n  actions=[1]\n}\n";
    let sibling = "offered=true";
    let result = check(
        "plugins/demo/menus/items.conf",
        text,
        &[
            ("plugins/demo/common.conf", common),
            ("plugins/demo/menus/sibling.conf", sibling),
        ],
    );
    assert!(result.needs_graph());
    assert_eq!(
        result.dependencies(),
        [
            Path::new("plugins/demo/common.conf"),
            Path::new("plugins/demo/menus/sibling.conf")
        ]
    );
    for (segment, path, source) in [
        ("offered", "plugins/demo/menus/sibling.conf", sibling),
        ("rule", "plugins/demo/common.conf", common),
        ("actions", "plugins/demo/common.conf", common),
    ] {
        let start = source.find(segment).unwrap();
        assert_eq!(
            target(&result, text, segment),
            Some((Some(Path::new(path)), start..start + segment.len()))
        );
    }
    assert_eq!(&text[missing(&result)[0].clone()], "absent");
}

#[test]
fn one_physical_document_multiple_ordered_instances_different_scopes_and_local_overrides() {
    let text = "old=0\none { include \"shared.conf\" }\nold=1\ntwo { include \"shared.conf\" }\ninclude \"shared.conf\"\nleaf=3\nref=${one.nested.key}\nref2=${two.nested.key}\nref3=${leaf}\nref4=${old}";
    let shared = "nested {include \"sub/root.conf\"}\nleaf=2\nold=9";
    let common = "key=true";
    let mut calls = BTreeMap::<PathBuf, usize>::new();
    let result = analyze(Path::new("items.conf"), text, |p, _| {
        *calls.entry(p.to_owned()).or_default() += 1;
        match p.to_str().unwrap() {
            "shared.conf" => Load::Text(shared.into()),
            "sub/root.conf" => Load::Text(common.into()),
            _ => Load::Missing,
        }
    });
    assert!(missing(&result).is_empty());
    assert!(calls.values().all(|n| *n == 1));
    let found = result
        .reference_targets()
        .iter()
        .filter(|t| &text[t.source()] == "key")
        .collect::<Vec<_>>();
    assert_eq!(found.len(), 2);
    for t in found {
        assert_eq!(
            result.reference_document(t),
            Some(Path::new("sub/root.conf"))
        );
        assert_eq!(&common[t.declaration()], "key");
    }
    let leaf = text.find("leaf=3").unwrap();
    assert_eq!(target(&result, text, "leaf"), Some((None, leaf..leaf + 4)));
    let old = shared.find("old").unwrap();
    assert_eq!(
        target(&result, text, "old"),
        Some((Some(Path::new("shared.conf")), old..old + 3))
    );
}

#[test]
fn direct_self_uses_import_before_owner_not_a_later_import() {
    let text = "include \"first.conf\"\na=${a}\ninclude \"last.conf\"";
    let result = check(
        "root.conf",
        text,
        &[("first.conf", "a=1"), ("last.conf", "a=2")],
    );
    let at = text.find("${a}").unwrap() + 2;
    let found = result
        .reference_targets()
        .iter()
        .find(|t| t.source().contains(&at))
        .unwrap();
    assert_eq!(
        result.reference_document(found),
        Some(Path::new("first.conf"))
    );
}

#[test]
fn cycles_unknowns_block_false_red_but_do_not_hide_subsequent_certain_overrides() {
    let text = "include \"sub/a.conf\"\na=2\nref=${a}\nno=${undecidable}";
    let result = check(
        "root.conf",
        text,
        &[("sub/a.conf", "include \"../root.conf\"\na=1")],
    );
    assert!(missing(&result).is_empty());
    let reference = result
        .reference_targets()
        .iter()
        .find(|t| &text[t.source()] == "a")
        .unwrap();
    assert!(result.reference_document(reference).is_none());
    assert_eq!(reference.declaration().start, text.find("a=2").unwrap());
}

#[test]
fn never_loads_external_escaping_or_private_paths_or_executes_ambient_substitutions() {
    for skip in [
        r#"url("https://invalid.invalid/x")"#,
        r#"classpath("thing.conf")"#,
        r#"file("../outside.conf")"#,
        r#"file("/outside.conf")"#,
        r#"file("C:/tmp/file.conf")"#,
        r#"file(".msstudio/cache.conf")"#,
        r#"file("\\\\server\\share\\a.conf")"#,
    ] {
        let text = format!("include {skip}\nlookup=${{unknown}}\nenv=${{HOME}}\nopt=${{?absent}}");
        let result = analyze(Path::new("root.conf"), &text, |_, _| {
            panic!("небезопасный путь передан хранилищу")
        });
        assert!(result.reference_targets().is_empty());
        assert!(missing(&result).is_empty());
    }
}

#[test]
fn optional_missing_explicit_file_does_not_hide_a_proven_missing_reference() {
    let text = "include file(\"missing.conf\")\na=${not_here}\nopt=${?ok}";
    let result = check("root.conf", text, &[]);
    assert_eq!(result.dependencies(), [Path::new("missing.conf")]);
    assert_eq!(
        missing(&result)
            .iter()
            .map(|r| &text[r.clone()])
            .collect::<Vec<_>>(),
        ["not_here"]
    );
}

#[test]
fn extensionless_prioritizes_conf_then_json_then_unknown_properties() {
    let text = "include \"defaults\"\nref=${key}\njson=${json_key}\nmaybe=${unknown}";
    let json = r#"{"key":1,"json_key":2}"#;
    let result = check(
        "configs/root.conf",
        text,
        &[
            ("configs/defaults.properties", "unknown=yes"),
            ("configs/defaults.json", json),
            ("configs/defaults.conf", "key=3"),
        ],
    );
    assert!(missing(&result).is_empty());
    let observed = result
        .reference_targets()
        .iter()
        .map(|t| {
            (
                &text[t.source()],
                result.reference_document(t).unwrap().to_owned(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(observed["key"], Path::new("configs/defaults.conf"));
    assert_eq!(observed["json_key"], Path::new("configs/defaults.json"));
}

#[test]
fn cache_round_trip_no_scalar_text_and_loaded_facts_equal_dirty_snapshot() {
    let included = r#""ключ.точка" = "SECRET USER VALUE""#;
    let bytes = serde_json::to_string(&parse_facts(included).unwrap()).unwrap();
    assert!(!bytes.contains("SECRET"));
    let cached: DocumentFacts = serde_json::from_str(&bytes).unwrap();
    let text = "include \"d.conf\"\nx=${\"ключ.точка\"}";
    let result = analyze(Path::new("root.conf"), text, |_, _| {
        Load::Facts(Arc::new(serde_json::from_str(&bytes).unwrap()))
    });
    assert_eq!(cached.source_bytes(), included.len());
    let declaration = target(&result, text, "ключ.точка").unwrap().1;
    assert_eq!(&included[declaration], "ключ.точка");
    let dirty = check("root.conf", text, &[("d.conf", "new_key=4")]);
    assert!(target(&dirty, text, "ключ.точка").is_none());
    assert_eq!(missing(&dirty).len(), 1);
    let mut wire = serde_json::from_str::<serde_json::Value>(&bytes).unwrap();
    wire["names"][0]["parent"] = serde_json::json!(42);
    assert!(serde_json::from_value::<DocumentFacts>(wire).is_err());
}

#[test]
fn no_graph_load_or_path_heap_for_ordinary_local_analysis_or_external_include_only() {
    for text in ["a=1\nb=${a}", "a=1", "include classpath(\"f.conf\")\na=1"] {
        let analysis = analyze(Path::new("root.conf"), text, |_, _| panic!("не нужен граф"));
        assert!(!analysis.needs_graph());
        assert!(analysis.dependencies().is_empty());
    }
}

#[test]
fn include_only_links_resolve_exact_argument_without_traversing_children() {
    let text = r#"
# include "comment.conf"
key = "include alternate.conf"
include required(file("./packs/names.properties"))
section { include "ключ\u0020название.conf" }
include url("https://example.invalid/path.conf")
include classpath("ignored.conf")
include "../../../outside.conf"
include "root.conf"
"#;
    let mut read = Vec::new();
    let result = analyze(Path::new("plans/root.conf"), text, |path, _| {
        read.push(path.to_owned());
        match path.to_str().unwrap() {
            "packs/names.properties" => Load::Text("backslash=\\".into()),
            "plans/ключ название.conf" => {
                Load::Text("include \"child.conf\"\nbroken=[".into())
            }
            _ => panic!("не читать посторонний файл: {}", path.display()),
        }
    });
    assert!(result.needs_graph());
    assert!(result.reference_targets().is_empty());
    let found: Vec<_> = result
        .include_targets()
        .iter()
        .map(|target| {
            (
                &text[target.source()],
                result.include_document(target).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "./packs/names.properties",
                Path::new("packs/names.properties")
            ),
            (
                r"ключ\u0020название.conf",
                Path::new("plans/ключ название.conf")
            ),
        ]
    );
    assert_eq!(
        read,
        [
            Path::new("packs/names.properties"),
            Path::new("plans/ключ название.conf")
        ]
    );
    assert!(crate::hocon::analyze(text).include_targets().is_empty());

    let triple = r#"include """literal.conf""""#;
    let analysis = check("root.conf", triple, &[("literal.conf", "key=1")]);
    let link = &analysis.include_targets()[0];
    assert_eq!(&triple[link.source()], "literal.conf");
}

#[test]
fn extensionless_include_links_only_to_a_single_confirmed_local_file() {
    let text = "include \"base\"";
    let single = check("root.conf", text, &[("base.json", "{}")]);
    assert_eq!(single.include_targets().len(), 1);
    assert_eq!(
        single.include_document(&single.include_targets()[0]),
        Some(Path::new("base.json"))
    );
    let multiple = check(
        "root.conf",
        text,
        &[("base.json", "{}"), ("base.conf", "key=1")],
    );
    assert!(multiple.include_targets().is_empty());
    let missing = check("root.conf", text, &[]);
    assert!(missing.include_targets().is_empty());
    let uncertain = analyze(Path::new("root.conf"), text, |path, _| {
        match path.to_str().unwrap() {
            "base.json" => Load::Text("{}".into()),
            "base.conf" => Load::Unknown,
            _ => Load::Missing,
        }
    });
    assert!(uncertain.include_targets().is_empty());
}

#[test]
fn depth_and_fanout_are_bounded_including_repeated_cached_expansion() {
    let text = "include \"n1.conf\"\na=${unknown}";
    let mut loads = 0;
    let analysis = analyze(Path::new("n0.conf"), text, |p, _| {
        loads += 1;
        let n = p.file_stem().unwrap().to_str().unwrap()[1..]
            .parse::<usize>()
            .unwrap()
            + 1;
        Load::Text(format!("include \"n{n}.conf\"").into())
    });
    assert!(loads <= MAX_DEPTH);
    assert!(missing(&analysis).is_empty());
    let text = "include \"repeat.conf\"\n".repeat(MAX_INCLUSIONS + 30) + "x=${missing}";
    let mut reads = 0;
    let result = analyze(Path::new("root.conf"), &text, |_, _| {
        reads += 1;
        Load::Text("x1=0".into())
    });
    assert_eq!(reads, 1);
    assert!(missing(&result).is_empty());
}

#[test]
fn rejected_inputs_also_count_against_the_total_read_budget() {
    // Properties не интерпретируется как HOCON; его байты всё равно считаются.
    let text = (0..10)
        .map(|i| format!("include file(\"{i}.properties\")\n"))
        .collect::<String>()
        + "x=${missing}";
    let mut supplied = 0;
    let mut loads = 0;
    let analysis = analyze(Path::new("root.conf"), &text, |_, budget| {
        supplied += budget;
        loads += 1;
        Load::Text("x".repeat(budget).into())
    });
    assert!(loads <= 4);
    assert_eq!(supplied + text.len(), MAX_EXPANDED_BYTES);
    assert!(missing(&analysis).is_empty());
}

#[test]
fn optional_and_unknown_values_do_not_hide_earlier_distinct_paths() {
    let source = "alpha.before=1\ninclude \"common.conf\"\nx=${alpha.before}\ny=${alpha.after}\nz=${missing}";
    let imported = "alpha { after=true }";
    let analysis = check("main.conf", source, &[("common.conf", imported)]);
    assert!(target(&analysis, source, "before").unwrap().0.is_none());
    assert_eq!(
        target(&analysis, source, "after").unwrap().0,
        Some(Path::new("common.conf"))
    );
    assert_eq!(missing(&analysis).len(), 1);
}

#[test]
fn later_opaque_include_cannot_hide_a_previous_nested_self_definition() {
    let source = "scope.value=1\nscope.value=${scope.value}\ninclude classpath(\"external.conf\")";
    let resolved = analyze(Path::new("root.conf"), source, |_, _| {
        panic!("не читаем classpath")
    });
    let (_, range) = target(&resolved, source, "value}").unwrap();
    assert_eq!(range, 6..11);
}

#[test]
fn reverse_edges_are_the_inverse_of_click_with_overrides_and_repeated_includes() {
    let source = "include \"common.conf\"\ninclude \"common.conf\"\nold=${score}\nscore=${score}\ncurrent=${score}\nlabel=\"score\"\n# ${score}\n";
    let common = "# α\nscore=7\n";
    let root = Path::new("types/main.conf");
    let file = Path::new("types/common.conf");
    let parsed = parse_facts(source).unwrap();
    let facts = Arc::new(parse_facts(common).unwrap());
    let reverse = indexed_references(root, &parsed, false, |p, _| {
        if p == file {
            Load::Facts(facts.clone())
        } else {
            Load::Missing
        }
    })
    .unwrap();
    let forward = check(
        root.to_str().unwrap(),
        source,
        &[(file.to_str().unwrap(), common)],
    );
    let destinations: Vec<_> = reverse
        .targets(root)
        .map(|(p, r)| (p, r.source(), r.declaration()))
        .collect();
    let expected: Vec<_> = forward
        .reference_targets()
        .iter()
        .map(|r| {
            (
                forward.reference_document(r).unwrap_or(root),
                r.source(),
                r.declaration(),
            )
        })
        .collect();
    assert_eq!(destinations, expected);
    assert_eq!(destinations.len(), 3);
    assert_eq!(
        destinations.iter().filter(|(p, _, _)| *p == file).count(),
        1
    );
    assert_eq!(
        destinations.iter().filter(|(p, _, _)| *p == root).count(),
        2
    );
}

#[test]
fn contextual_child_without_a_standalone_target_is_not_a_proven_usage() {
    let source = "copy=${someValue}";
    let query = parse_facts(source).unwrap();
    let result =
        indexed_references(Path::new("child.conf"), &query, true, |_, _| Load::Missing).unwrap();
    assert_eq!(result.targets(Path::new("child.conf")).count(), 0);
    assert_eq!(result.uncertain, ["someValue"]);
    let standalone =
        indexed_references(Path::new("child.conf"), &query, false, |_, _| Load::Missing).unwrap();
    assert!(
        standalone.uncertain.is_empty(),
        "отсутствие в доказанном standalone-контексте не делает одноимённые ключи неопределёнными"
    );
}

#[test]
fn declaration_only_documents_request_lenses_but_array_entries_and_invalid_documents_do_not() {
    assert!(crate::hocon::analyze("section.value=2").has_declarations());
    assert!(!crate::hocon::analyze("[{x=2}]").has_declarations());
    assert!(!crate::hocon::analyze("broken = }").has_declarations());
    assert!(!crate::hocon::analyze("# nothing").has_declarations());
}

fn completion(marked: &str, files: &[(&str, &str)]) -> Option<(SubstitutionCompletion, String)> {
    let caret = marked.find('|').unwrap();
    let text = marked.replacen('|', "", 1);
    let suggestions = complete_substitution(
        Path::new("plugins/demo/root.conf"),
        &text,
        caret,
        |path, _| {
            files
                .iter()
                .find(|(name, _)| Path::new(name) == path)
                .map_or(Load::Missing, |(_, source)| Load::Text(Arc::from(*source)))
        },
    )?;
    Some((suggestions, text))
}

#[test]
fn completion_uses_root_paths_and_active_segment_even_during_typing() {
    for (marked, prefix, range, names) in [
        (
            "alpha=1\nserver { port=2, pool=3 }\nref=${|}",
            "",
            "",
            vec!["alpha", "server"],
        ),
        (
            "alpha=1\nserver { port=2, pool=3 }\nref=${?se|}",
            "se",
            "se",
            vec!["alpha", "server"],
        ),
        (
            "alpha=1\nserver { port=2, pool=3 }\nref=${server.po|rt}",
            "po",
            "port",
            vec!["pool", "port"],
        ),
        (
            "server { ports { first=2 } }\nref=${ser|ver.ports.first}",
            "ser",
            "server",
            vec!["server"],
        ),
        (
            "server { port=2, pool=3 }\nref=${server.|",
            "",
            "",
            vec!["pool", "port"],
        ),
        (
            "server { port=2, pool=3 }\nref=${server.po|[]}",
            "po",
            "po",
            vec!["pool", "port"],
        ),
        (
            "server { port=2, pool=3 }\nref=${server.po|[]",
            "po",
            "po",
            vec!["pool", "port"],
        ),
        (
            "alpha=1\nnested { inner=2, ref=${al|}",
            "al",
            "al",
            vec!["alpha", "nested"],
        ),
        (
            "alpha=1\nnested { inner=2, ref=${|",
            "",
            "",
            vec!["alpha", "nested"],
        ),
        ("alpha=1\narr=[${al|}]", "al", "al", vec!["alpha"]),
    ] {
        let (result, text) = completion(marked, &[]).unwrap_or_else(|| panic!("{marked}"));
        assert_eq!(result.prefix, prefix, "{marked}");
        assert_eq!(&text[result.range], range, "{marked}");
        // В некоторых вложенных присваиваниях родитель является прямой
        // самоссылкой при выборе целого объекта; это проверяет resolve.
        assert_eq!(result.candidates, names, "{marked}");
    }
}

#[test]
fn completion_resolves_quoted_keys_and_preserves_outer_path() {
    let (result, text) = completion("\"path.name\" { \"foo.bar\"=1, \"путь с пробелами\"=2, field=3 }\nref=${\"path.name\".\"foo|\".tail}", &[]).unwrap();
    assert_eq!(result.prefix, "foo");
    assert_eq!(&text[result.range], "\"foo\"");
    assert_eq!(result.candidates, ["field", "foo.bar", "путь с пробелами"]);
    let (result, text) = completion("\"foo.bar\"=1\nref=${\"fo|}", &[]).unwrap();
    assert_eq!(&text[result.range], "\"fo");
    assert_eq!(result.prefix, "fo");
    assert_eq!(result.candidates, ["foo.bar"]);
    let (result, _) = completion("\"foo.bar\"=1\nref=${\"foo.|", &[]).unwrap();
    assert_eq!(result.prefix, "foo.");
    assert_eq!(result.candidates, ["foo.bar"]);
    assert_eq!(
        crate::hocon::substitution_literal("foo.bar", false),
        "\"foo.bar\""
    );
    assert_eq!(
        crate::hocon::substitution_literal("a\"b", false),
        "\"a\\\"b\""
    );
    assert_eq!(crate::hocon::substitution_literal("поле", false), "поле");
    assert_eq!(
        crate::hocon::substitution_literal("field", true),
        "\"field\""
    );
}

#[test]
fn completion_rejects_non_reference_and_non_value_positions() {
    for marked in [
        "alpha=1\n# ${al|}",
        "alpha=1\n// ${al|}",
        "alpha=1\nref=\"${al|}\"",
        "alpha=1\nref=\"\"\"line\n${al|}\n\"\"\"",
        "alpha=1\n${al|}=2",
        "alpha=1\ninclude \"${al|}\"",
        "alpha=1\nref=${alpha}, after=foo|",
        "alpha=1\nref=${alpha} # ${al|}",
        "alpha=1\nref=\"bad\\q\"\nother=${al|}",
    ] {
        assert!(completion(marked, &[]).is_none(), "{marked}");
    }
}

#[test]
fn completion_applies_includes_scopes_replacements_and_self_reference() {
    let files = [
        (
            "plugins/demo/shared.conf",
            "fromImport=1\nserver { port=2 }\ninclude \"next.conf\"",
        ),
        ("plugins/demo/next.conf", "late=2"),
        ("plugins/demo/unrelated.conf", "hidden=1"),
    ];
    let (result, _) =
        completion("outer { include \"shared.conf\" }\nref=${outer.|}", &files).unwrap();
    assert_eq!(result.candidates, ["fromImport", "late", "server"]);
    let (result, _) =
        completion("include \"shared.conf\"\nserver=5\nref=${server.|}", &files).unwrap();
    assert!(result.candidates.is_empty());
    let (result, _) = completion("include \"shared.conf\"\nlocal=1\nref=${|}", &files).unwrap();
    assert_eq!(result.candidates, ["fromImport", "late", "local", "server"]);
    let (result, _) = completion(
        "before=1\ninclude url(\"https://example.invalid/a\")\nafter=2\nref=${|}",
        &[],
    )
    .unwrap();
    assert_eq!(result.candidates, ["after"]);
    let (result, _) = completion("old=7\nold=${|}\nnew=1", &[]).unwrap();
    assert_eq!(result.candidates, ["new", "old"]);
    let (result, _) = completion(
        "server { retained=1 }\nserver=${opaque}\nserver { current=2 }\nref=${server.|}",
        &[],
    )
    .unwrap();
    assert_eq!(result.candidates, ["current"]);
}

#[test]
fn completion_prefix_reuses_only_one_lexical_segment() {
    use crate::hocon::substitution_segment_prefix as prefix;
    assert_eq!(prefix("поле", "по".len()).as_deref(), Some("по"));
    assert_eq!(prefix("\"some.key\"", 6).as_deref(), Some("some."));
    assert_eq!(prefix("\"some.", 6).as_deref(), Some("some."));
    for invalid in [
        "foo.",
        "foo.bar",
        "foo}",
        "?foo",
        "foo # comment",
        "foo\nbar",
    ] {
        assert!(prefix(invalid, invalid.len()).is_none(), "{invalid}");
    }
}

#[test]
fn completion_never_materializes_an_oversized_interactive_path() {
    let source = format!("{}=1\nsmall=2\nref=${{|}}", "a".repeat(4097));
    let (result, _) = completion(&source, &[]).unwrap();
    assert_eq!(result.candidates, ["small"]);
}

#[test]
fn completion_uses_the_proven_parent_path_including_significant_whitespace() {
    let (result, _) =
        completion("one { wrong=1 }\n\"one \" { right=2 }\nref=${one .|}", &[]).unwrap();
    assert_eq!(result.candidates, ["right"]);
    let (result, text) = completion("one { b=1, \" b\"=2 }\nref=${one. b|}", &[]).unwrap();
    assert_eq!(&text[result.range], " b");
    assert_eq!(result.candidates, [" b", "b"]);
}

#[test]
fn unused_include_has_exact_range_and_reason_only_with_proven_no_contribution() {
    use crate::{hocon::HoconDiagnosticReason as R, syntax::DiagnosticReason as D};
    for (source, included, reason) in [
        (
            "# 🐾\n  include \"defs.conf\" # комментарий\nx=1",
            "# пусто\n",
            R::EmptyInclude,
        ),
        (
            "include file(\n  \"defs.conf\"\n)\na=${name}",
            "{\n // пусто\n}",
            R::EmptyInclude,
        ),
        (
            "group {\n include \"defs.conf\"\n\"п.о\"=true\nb=2\n}",
            "\"п.о\"=123\nb { x=2 }",
            R::OverriddenInclude,
        ),
    ] {
        let start = source.find("include").unwrap();
        let end = if source[start..].starts_with("include file(") {
            source[start..].find(')').unwrap() + start + 1
        } else {
            start + "include \"defs.conf\"".len()
        };
        let expected = start..end;
        for cached in [false, true] {
            let result = analyze(Path::new("root.conf"), source, |path, _| {
                assert_eq!(path, Path::new("defs.conf"));
                if cached {
                    let bytes = serde_json::to_vec(&parse_facts(included).unwrap()).unwrap();
                    Load::Facts(Arc::new(serde_json::from_slice(&bytes).unwrap()))
                } else {
                    Load::Text(Arc::from(included))
                }
            });
            let diagnostics = result
                .diagnostics
                .iter()
                .filter(|d| d.kind == HoconDiagnosticKind::UnusedInclude)
                .collect::<Vec<_>>();
            assert_eq!(diagnostics.len(), 1, "{source}");
            assert_eq!(diagnostics[0].range, expected);
            assert_eq!(diagnostics[0].reason, Some(D::Hocon(reason)));
            assert!(
                result.unused_include_at(start).is_some()
                    && result.unused_include_at(end - 1).is_some()
            );
            assert!(result.unused_include_at(end).is_none());
        }
    }
}

#[test]
fn includes_that_contribute_or_have_uncertain_semantics_never_turn_gray() {
    for (source, included) in [
        ("include \"d.conf\"", "port=25565"), // прямое чтение плагином
        ("include \"d.conf\"\na=2", "a=1\nb=2"),
        ("include \"d.conf\"\na { added=true }", "a { keep=true }"),
        ("include \"d.conf\"\na += 2", "a=[1]"),
        ("include \"d.conf\"\na=${a} foo\na=4", "a=1"),
        ("include \"d.conf\"\na=${?name}", "a=1"),
        ("include \"d.conf\"\nb { a=1 }", "a=1"),
        ("include \"d.conf\"\na.b=1", "\"a.b\" = 2"),
        ("a=2\ninclude \"d.conf\"", "a=1"),
        ("include \"d.conf\"\na=2", "a=${?A}"),
        ("include required(file(\"d.conf\"))", "# пусто"),
        ("include \"d.conf\"", "[]"),
        ("include \"d.conf\"", "a={"),
        ("include \"d.conf\"", "include \"root.conf\""),
        (
            "include \"d.conf\"\na=2",
            "include url(\"https://example.invalid/x\")\na=1",
        ),
        (
            "include \"d.conf\"\na=2",
            "a=[{include classpath(\"external.conf\")}]",
        ),
        ("include \"missing.conf\"\ninclude \"d.conf\"", "{}"),
        ("include classpath(\"d.conf\")", "{}"),
    ] {
        let result = check("root.conf", source, &[("d.conf", included)]);
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|d| d.kind == HoconDiagnosticKind::UnusedInclude),
            "{source} / {included}"
        );
    }
}

#[test]
fn hocon_extension_of_the_including_document_does_not_make_name_hocon_an_exact_include() {
    let source = "include \"name.hocon\"";
    let analysis = check(
        "main.hocon",
        source,
        &[("name.hocon", "{}"), ("name.hocon.conf", "port=25565")],
    );
    assert!(
        !analysis
            .diagnostics
            .iter()
            .any(|d| d.kind == HoconDiagnosticKind::UnusedInclude)
    );
}
