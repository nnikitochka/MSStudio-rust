use crate::folding::{CollectionStyle, FoldIndex, FoldKind, FoldLabel};
use std::sync::Arc;
fn has(source: &str, index: &FoldIndex, kind: FoldKind, expected: &str) -> bool {
    index.regions().iter().any(|r| {
        r.kind == kind
            && source
                .get(r.range())
                .is_some_and(|s| s == expected || s.trim_end_matches(['\n', '\r']) == expected)
    })
}

#[test]
fn json_collection_counts_real_ranges_no_string_brace_or_partial_tree() {
    let source =
        "{\n  \"к\": [1,\n    {\"nested\": true}, 2],\n  \"text\": \"{\\\"x\\\": [1,2]}\"\n}";
    let a = crate::json::analyze(source);
    assert!(has(source, a.folds(), FoldKind::Object, source));
    assert!(has(
        source,
        a.folds(),
        FoldKind::Array,
        "[1,\n    {\"nested\": true}, 2]"
    ));
    let regions = a.folds().regions();
    assert_eq!(regions.len(), 2);
    assert_eq!(
        regions[0].label,
        FoldLabel::Collection {
            style: CollectionStyle::JsonObject,
            count: 2,
            prefix: None
        }
    );
    assert_eq!(
        regions[1].label,
        FoldLabel::Collection {
            style: CollectionStyle::JsonArray,
            count: 3,
            prefix: None
        }
    );
    assert!(
        crate::json::analyze("{\n\"broken\": [")
            .folds()
            .regions()
            .is_empty()
    );
    let bom = format!("\u{feff}{source}");
    let b = crate::json::analyze(&bom);
    assert_eq!(b.folds().regions()[0].range(), 3..bom.len());
}

#[test]
fn yaml_compound_pairs_items_scalars_comments_and_multiple_documents() {
    let source = "---\nroot:\n  list:\n    - x\n    - y\n  text: |\n    {not: a mapping}\n    [not, a sequence]\n  flow: [one, two]\n# first\n# second\n# third\n---\nflat: yes\n";
    let analysis = crate::yaml::analyze(source);
    let folds = analysis.folds();
    assert!(folds.regions().iter().any(|r| matches!(&r.label,FoldLabel::Collection{style:CollectionStyle::YamlMapping,count:3,prefix:Some(p)} if p.as_ref()=="root: ")));
    assert!(folds.regions().iter().any(|r| matches!(&r.label,FoldLabel::Collection{style:CollectionStyle::YamlBlockSequence,count:2,prefix:Some(p)} if p.as_ref()=="list: ")));
    assert!(folds.regions().iter().any(|r| matches!(&r.label,FoldLabel::Collection{style:CollectionStyle::YamlFlowSequence,count:2,prefix:Some(p)} if p.as_ref()=="flow: ")));
    assert_eq!(
        folds
            .regions()
            .iter()
            .filter(|r| r.kind == FoldKind::Document)
            .count(),
        2
    );
    let scalar = folds
        .regions()
        .iter()
        .find(|r| r.kind == FoldKind::Scalar)
        .unwrap()
        .range();
    assert!(source[scalar.clone()].contains("{not: a mapping}"));
    assert!(!folds.regions().iter().any(|r| r.kind != FoldKind::Scalar
        && scalar.start <= r.range().start
        && r.range().end <= scalar.end));
    assert!(has(
        source,
        folds,
        FoldKind::Comment,
        "# first\n# second\n# third"
    ));
}

#[test]
fn yaml_local_error_does_not_remove_proven_sibling_folds() {
    let source = "before:\n  color: '&aBefore'\n  list:\n    - one\n    - two\nbroken:\n  msg: '&bFirst\n  continuation\n  last''s quote'\nafter:\n  color: '&cAfter'\n  list:\n    - red\n    - blue\ntail: value\n";
    let analysis = crate::yaml::analyze(source);
    assert!(!analysis.has_structure());
    assert_eq!(analysis.diagnostics.len(), 1);
    assert_eq!(
        analysis.diagnostics[0].kind,
        crate::yaml::YamlDiagnosticKind::Syntax
    );
    assert_eq!(
        analysis.diagnostics[0].reason,
        Some(crate::syntax::DiagnosticReason::Yaml(
            crate::yaml::YamlDiagnosticReason::InvalidIndentation
        ))
    );
    let before = source.find("broken:").unwrap();
    let after = source.find("after:").unwrap();
    let regions = analysis.folds().regions();
    assert_eq!(regions.len(), 4);
    assert!(regions.iter().all(|region| {
        let range = region.range();
        range.end <= before || range.start >= after
    }));
    assert_eq!(
        regions.iter().map(|region| region.kind).collect::<Vec<_>>(),
        [
            FoldKind::Object,
            FoldKind::Array,
            FoldKind::Object,
            FoldKind::Array
        ]
    );
    assert_eq!(analysis.sticky_scopes().scopes().len(), 4);
    assert!(analysis.protected_scalar_ranges().next().is_none());
    assert!(analysis.adjacent_brace(0).is_none());

    let corrected = source
        .replace("\n  continuation", "\n    continuation")
        .replace("\n  last", "\n    last");
    let complete = crate::yaml::analyze(&corrected);
    assert!(complete.has_structure());
    assert!(complete.diagnostics.is_empty());
    assert_eq!(complete.folds().regions().len(), 6);
    for safe in regions {
        assert!(has(
            &corrected,
            complete.folds(),
            safe.kind,
            &source[safe.range()]
        ));
    }
}

#[test]
fn yaml_recovery_does_not_create_folds_inside_error_or_pair_regions_across_it() {
    let source = "#region before\nfirst:\n  child:\n    - one\n    - two\n#endregion\n#region across\nbroken:\n  key: 'unterminated\n  next: yes\n#endregion\nafter:\n  - red\n  - blue\n";
    let analysis = crate::yaml::analyze(source);
    assert!(!analysis.has_structure());
    assert!(!analysis.diagnostics.is_empty());
    let broken = source.find("broken:").unwrap();
    let after = source.find("after:").unwrap();
    let regions = analysis.folds().regions();
    assert!(regions.iter().any(|region| region.kind == FoldKind::Region));
    assert_eq!(
        regions
            .iter()
            .filter(|region| region.kind == FoldKind::Region)
            .count(),
        1
    );
    assert!(regions.iter().any(|region| region.range().start == after));
    assert!(regions.iter().all(|region| {
        let range = region.range();
        range.end <= broken || range.start >= after
    }));

    // При ERROR вместо корня даже синтаксически похожие дети — лишь
    // эвристика восстановления парсера. Такие группы не сворачиваем.
    let no_reliable_root =
        "before:\n  list: [one, two]\nbroken: { item: ] }\nafter:\n  list: [three, four]\n";
    let analysis = crate::yaml::analyze(no_reliable_root);
    assert!(!analysis.has_structure());
    assert!(analysis.folds().regions().is_empty());
}

#[test]
fn toml_preserves_header_and_folds_nonempty_inline_values_only() {
    let source = "[table]\na = [1, 2]\nb = { name = \"{x}\", items = [3] }\nc = []\nd = {}\n\n[[more]]\na = 4\n\n[empty]\n";
    let a = crate::toml::analyze(source);
    let folds = a.folds();
    assert!(has(
        source,
        folds,
        FoldKind::Table,
        "\na = [1, 2]\nb = { name = \"{x}\", items = [3] }\nc = []\nd = {}"
    ));
    assert!(has(source, folds, FoldKind::Table, "\na = 4"));
    assert!(has(source, folds, FoldKind::Array, "[1, 2]"));
    assert!(has(source, folds, FoldKind::Array, "[3]"));
    assert!(has(
        source,
        folds,
        FoldKind::Object,
        "{ name = \"{x}\", items = [3] }"
    ));
    assert!(!has(source, folds, FoldKind::Array, "[]"));
    assert!(!has(source, folds, FoldKind::Object, "{}"));
}

#[test]
fn hocon_only_real_parser_containers_not_substitutions_or_quoted_braces() {
    let source = "server {\n list = [1,\n 2]\n ref = ${other.path}\n value = \"{not object}\"\n}\n";
    let a = crate::hocon::analyze(source);
    let folds = a.folds();
    assert!(has(
        source,
        folds,
        FoldKind::Object,
        "{\n list = [1,\n 2]\n ref = ${other.path}\n value = \"{not object}\"\n}"
    ));
    assert!(has(source, folds, FoldKind::Array, "[1,\n 2]"));
    assert_eq!(folds.regions().len(), 2);
    assert!(
        crate::hocon::analyze("a {\n x = [1,")
            .folds()
            .regions()
            .is_empty()
    );
}

#[test]
fn json_toml_fold_independent_groups_and_leave_error_unfoldable() {
    let source = "{\n  \"before\": {\n    \"list\": [\n      1,\n      2\n    ]\n  },\n  \"broken\": ,\n  \"after\": {\n    \"list\": [\n      3,\n      4\n    ]\n  }\n}";
    let json = crate::json::analyze(source);
    assert!(!json.has_structure());
    assert!(!json.diagnostics.is_empty());
    let broken = source.find("\"broken\"").unwrap();
    let after = source.find("\"after\"").unwrap();
    assert_eq!(json.folds().regions().len(), 4);
    assert!(json.folds().regions().iter().all(|region| {
        let range = region.range();
        range.end <= broken || range.start >= after
    }));
    assert_eq!(json.sticky_scopes().scopes().len(), 4);

    let source =
        "[before]\nlist = [\n  1,\n  2\n]\n[broken]\noops = ]\n[after]\nlist = [\n  3,\n  4\n]\n";
    let toml = crate::toml::analyze(source);
    assert!(!toml.has_structure());
    assert!(!toml.diagnostics.is_empty());
    let broken = source.find("[broken]").unwrap();
    let after = source.find("[after]").unwrap();
    assert_eq!(toml.folds().regions().len(), 4);
    assert!(toml.folds().regions().iter().all(|region| {
        let range = region.range();
        range.end <= broken || range.start >= after
    }));
    assert_eq!(toml.sticky_scopes().scopes().len(), 4);
}

#[test]
fn hocon_only_recovers_on_a_proven_field_boundary_and_keeps_closed_prefix() {
    let local = "before {\n  list = [\n    1\n    2\n  ]\n}\nbroken = ]\nafter {\n  list = [\n    3\n    4\n  ]\n}\n";
    let a = crate::hocon::analyze(local);
    assert!(!a.has_structure());
    assert_eq!(a.diagnostics.len(), 1);
    let broken = local.find("broken").unwrap();
    let after = local.find("after").unwrap();
    assert_eq!(a.folds().regions().len(), 4);
    assert!(a.folds().regions().iter().all(|region| {
        let range = region.range();
        range.end <= broken || range.start >= after
    }));
    assert_eq!(a.sticky_scopes().scopes().len(), 4);
    let fatal = local.replace("broken = ]", "broken = [\n  1,\n  }");
    let a = crate::hocon::analyze(&fatal);
    assert!(!a.has_structure());
    assert!(!a.diagnostics.is_empty());
    assert_eq!(a.folds().regions().len(), 2);
    assert!(
        a.folds()
            .regions()
            .iter()
            .all(|region| region.range().end <= broken)
    );
}

#[test]
fn strict_lexical_errors_are_not_hidden_after_first_diagnostic() {
    let source = "{\n  \"bad1\": {\n    \"value\": \"\\q\"\n  },\n  \"bad2\": {\n    \"value\": \"\\uZZZZ\"\n  },\n  \"good\": {\n    \"value\": 1\n  }\n}";
    let a = crate::json::analyze(source);
    assert_eq!(a.diagnostics.len(), 1);
    let good = source.find("\"good\"").unwrap();
    assert!(
        a.folds()
            .regions()
            .iter()
            .any(|region| region.range().start >= good)
    );
    assert!(
        a.folds()
            .regions()
            .iter()
            .all(|region| region.range().start >= good)
    );

    let source =
        "bad1 {\n  msg = \"\\q\"\n}\nbad2 {\n  msg = \"\\uZZZZ\"\n}\ngood {\n  value = 1\n}\n";
    let a = crate::hocon::analyze(source);
    assert_eq!(a.diagnostics.len(), 1);
    let good = source.find("good").unwrap();
    assert!(
        a.folds()
            .regions()
            .iter()
            .any(|region| region.range().start >= good)
    );
    assert!(
        a.folds()
            .regions()
            .iter()
            .all(|region| region.range().start >= good)
    );
}

#[test]
fn json_real_comment_folding_remains_visual_despite_strict_diagnostic() {
    let source = "{\n  /* first\n     second */\n  \"safe\": {\n    \"value\": true\n  }\n}";
    let analysis = crate::json::analyze(source);
    assert!(!analysis.diagnostics.is_empty());
    assert!(has(
        source,
        analysis.folds(),
        FoldKind::Comment,
        "/* first\n     second */"
    ));
    assert!(
        analysis
            .folds()
            .regions()
            .iter()
            .any(|region| region.kind == FoldKind::Object)
    );
}

#[test]
fn properties_custom_markers_only_comments_not_dotted_keys_or_continued_value() {
    let source = "a.b.one=1\na.b.two=2\n#region Real\nquoted=\"{fake}\"\n#endregion\nx=continued\\\n  #region not a comment\ny=z\n#endregion\n";
    let a = crate::properties::analyze(source);
    assert_eq!(a.folds().regions().len(), 1);
    let region = &a.folds().regions()[0];
    assert_eq!(region.kind, FoldKind::Region);
    assert_eq!(region.label, FoldLabel::Text(Arc::from("Real")));
    assert_eq!(
        &source[region.range()],
        "#region Real\nquoted=\"{fake}\"\n#endregion"
    );
}

#[test]
fn markdown_exact_block_ranges_and_no_fold_evidence_from_projected_analysis() {
    let source = "---\ntitle: test\n---\n# Heading\nParagraph one\nParagraph two\n\n## Child\n```text\n# not heading\n```\n\n> alpha\n> beta\n\n- first\n  - nested\n- last\n\n[x](https://example.test)\n\n# Next\nbody\n";
    let doc = crate::markdown::Document::parse(source).unwrap();
    let folds = doc.folds().unwrap();
    assert!(has(
        source,
        folds,
        FoldKind::FrontMatter,
        "---\ntitle: test\n---"
    ));
    assert!(has(
        source,
        folds,
        FoldKind::Fence,
        "```text\n# not heading\n```"
    ));
    assert!(has(
        source,
        folds,
        FoldKind::Paragraph,
        "Paragraph one\nParagraph two"
    ));
    assert!(has(source, folds, FoldKind::Quote, "> alpha\n> beta"));
    assert!(has(
        source,
        folds,
        FoldKind::List,
        "- first\n  - nested\n- last"
    ));
    assert!(has(source, folds, FoldKind::Link, "https://example.test"));
    assert_eq!(
        folds
            .regions()
            .iter()
            .filter(|r| r.kind == FoldKind::Heading)
            .count(),
        3
    );
    let after = source.replace("Paragraph two", "Paragraph 2");
    assert!(doc.edited_line(source, &after).unwrap().folds().is_none());
    assert!(
        !crate::markdown::Document::parse("```\n# not heading\n")
            .unwrap()
            .folds()
            .unwrap()
            .regions()
            .iter()
            .any(|r| r.kind == FoldKind::Fence)
    );
}
