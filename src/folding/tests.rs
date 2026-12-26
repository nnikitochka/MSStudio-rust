use super::*;
use crate::editor_engine::{EditorBuffer, Replacement, Selection, TextLimit};

fn index(source: &str, ranges: impl IntoIterator<Item = Range<usize>>) -> FoldIndex {
    let mut builder = FoldBuilder::default();
    for range in ranges {
        builder.push(range, FoldKind::Object, FoldLabel::Fixed("{...}"));
    }
    builder.finish(source)
}
fn buffer(text: &str) -> EditorBuffer {
    EditorBuffer::new(text.into(), TextLimit::default()).unwrap()
}
fn range_of(text: &str, part: &str) -> Range<usize> {
    let start = text.find(part).unwrap();
    start..start + part.len()
}
fn visual(projection: &FoldProjection, document: &DocumentSnapshot, row: usize) -> String {
    let mut output = String::new();
    for part in projection.row(document, row).unwrap().parts() {
        match part {
            RowPart::Source(range) => output.push_str(&document.text()[range]),
            RowPart::Placeholder(region) => match &region.label {
                FoldLabel::Fixed(text) => output.push_str(text),
                _ => panic!("fixture label"),
            },
        }
    }
    output
}

#[test]
fn sparse_projection_nested_and_chained_midline_folds_preserve_source_suffix() {
    let text = "🐱 pre {\na [\nb\n] c\n} middle {\nlast\n} suffix\ntail\n";
    let document = buffer(text);
    let outer = range_of(text, "{\na [\nb\n] c\n}");
    let child = range_of(text, "[\nb\n]");
    let second = range_of(text, "{\nlast\n}");
    let index = index(text, [outer.clone(), child.clone(), second.clone()]);
    assert_eq!(
        index
            .regions()
            .iter()
            .map(FoldRegion::range)
            .collect::<Vec<_>>(),
        [outer.clone(), child.clone(), second.clone()]
    );
    let mut state = FoldState::default();
    state.install(document.revision(), &index);
    assert!(state.toggle(document.revision(), &index, 1));
    let p = state.projection(document.view()).unwrap();
    assert_eq!(visual(&p, document.view(), 1), "a {...} c");
    assert!(state.toggle(document.revision(), &index, 0));
    assert!(state.toggle(document.revision(), &index, 2));
    let p = state.projection(document.view()).unwrap();
    assert_eq!(p.line_count(), 3);
    assert_eq!(
        visual(&p, document.view(), 0),
        "🐱 pre {...} middle {...} suffix"
    );
    assert_eq!(visual(&p, document.view(), 1), "tail");
    assert_eq!(visual(&p, document.view(), 2), "");
    for row in 0..=6 {
        assert_eq!(p.visual_row(row), Some(0));
    }
    assert_eq!(p.physical_row(0), Some(0));
    assert_eq!(p.physical_row(1), Some(7));
    assert_eq!(p.hidden_at(child.start + 1).unwrap().range(), outer);
    assert!(p.hidden_at(outer.start).is_none());
    assert!(p.hidden_at(outer.end).is_none());
    assert_eq!(p.effective_regions().count(), 2);
    assert!(state.toggle(document.revision(), &index, 0));
    assert!(state.is_collapsed(&index.regions()[1]));
    assert!(state.expand_at(document.revision(), child.start + 1));
    assert!(!state.is_collapsed(&index.regions()[1]));
    assert_eq!(document.text(), text);
}

#[test]
fn same_row_inline_adjacent_regions_and_crlf_have_exact_mapping() {
    let text = "a [α]{} b\r\nnext\r\n";
    let document = EditorBuffer::new_read_only(text.into()).unwrap();
    let index = index(text, [range_of(text, "[α]"), range_of(text, "{}")]);
    let mut state = FoldState::default();
    state.install(document.revision(), &index);
    for id in 0..2 {
        assert!(state.toggle(document.revision(), &index, id));
    }
    let projection = state.projection(document.view()).unwrap();
    assert_eq!(projection.line_count(), 3);
    assert_eq!(visual(&projection, document.view(), 0), "a {...}{...} b");
    assert_eq!(visual(&projection, document.view(), 1), "next");
    assert_eq!(visual(&projection, document.view(), 2), "");
    assert_eq!(projection.physical_row(1), Some(1));
}

#[test]
fn invalid_utf8_crossing_duplicate_and_limited_candidates_never_hide_unknown_bytes() {
    let text = "🐱abcdef";
    let index = index(text, [1..5, 4..8, 4..8, 6..10, 8..10, 0..99]);
    assert_eq!(
        index
            .regions()
            .iter()
            .map(FoldRegion::range)
            .collect::<Vec<_>>(),
        [4..8, 8..10]
    );
    let mut builder = FoldBuilder::default();
    for _ in 0..=MAX_FOLD_REGIONS {
        builder.push(4..8, FoldKind::Array, FoldLabel::Fixed("[...]"));
    }
    assert!(builder.finish(text).regions().is_empty());
}

#[test]
fn revision_and_installed_index_guard_remap_only_exact_untouched_regions() {
    let text = "pre\n{\nvalue\n}\npost";
    let mut document = buffer(text);
    let original = range_of(text, "{\nvalue\n}");
    let old_index = index(text, [original.clone()]);
    let other_index = index(text, std::iter::once(1..3));
    let mut state = FoldState::default();
    let old = document.revision();
    state.install(old, &old_index);
    assert!(!state.toggle(old, &other_index, 0));
    assert!(state.toggle(old, &old_index, 0));
    document
        .apply(
            old,
            &[Replacement {
                range: 0..3,
                text: "long pre",
            }],
            &[Selection::caret(8)],
            0,
        )
        .unwrap();
    let new = document.revision();
    state.rebase_edit(old, new, 0..3, 8);
    assert!(!state.is_current(new));
    assert!(!state.toggle(new, &old_index, 0));
    let expected = (original.start + 5)..(original.end + 5);
    let p = state.projection(document.view()).unwrap();
    assert_eq!(p.effective_regions().next().unwrap().range(), expected);
    let fresh = index(document.text(), [expected.clone()]);
    state.install(new, &fresh);
    assert!(state.is_current(new));
    assert!(state.is_collapsed(&fresh.regions()[0]));
    // Touch exact fold boundary: expand even though the next analysis could
    // eventually produce a similar region at new coordinates.
    document
        .apply(
            new,
            &[Replacement {
                range: expected.start..expected.start,
                text: "X",
            }],
            &[Selection::caret(expected.start + 1)],
            0,
        )
        .unwrap();
    state.rebase_edit(new, document.revision(), expected.start..expected.start, 1);
    assert_eq!(
        state
            .projection(document.view())
            .unwrap()
            .effective_regions()
            .count(),
        0
    );
    let other = buffer(document.text());
    assert!(state.projection(other.view()).is_none());
    state.install(other.revision(), &fresh);
    assert!(!state.is_collapsed(&fresh.regions()[0]));
    state.rebase_edit(
        other.revision(),
        other.revision(),
        usize::MAX..usize::MAX,
        usize::MAX,
    );
    assert!(state.projection(other.view()).is_none());
}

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
