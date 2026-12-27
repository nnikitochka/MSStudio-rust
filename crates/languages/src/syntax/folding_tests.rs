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
