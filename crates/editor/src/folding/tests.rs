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

#[test]
fn popup_group_availability_and_updates_use_the_same_selected_regions() {
    let source = "{\ninside [\narray\n]\n}\n{\noutside\n}\n";
    let document = buffer(source);
    let nested = range_of(source, "[\narray\n]");
    let first = range_of(source, "{\ninside [\narray\n]\n}");
    let other = range_of(source, "{\noutside\n}");
    let index = index(source, [first.clone(), nested.clone(), other.clone()]);
    let revision = document.revision();
    let mut state = FoldState::default();
    state.install(revision, &index);
    assert!(state.toggle(revision, &index, 2));
    // Скрыт другой блок, а внутри выбранного диапазона все ещё раскрыто.
    assert!(!state.group_changes(
        revision,
        &index,
        FoldGroup::All,
        first.clone(),
        false,
        |_| true
    ));
    assert!(
        state
            .plan_group(revision, &index, FoldGroup::All, first.clone(), false)
            .is_none()
    );
    let plan = state
        .plan_group(revision, &index, FoldGroup::All, first.clone(), true)
        .unwrap();
    assert_eq!(plan.hidden_by(nested.start + 1), Some(first.start));
    assert!(state.apply_group(plan));
    assert!(
        index
            .regions()
            .iter()
            .all(|region| state.is_collapsed(region))
    );
    let plan = state
        .plan_group(revision, &index, FoldGroup::Subtree(0), 0..0, false)
        .unwrap();
    assert!(state.apply_group(plan));
    assert!(!state.is_collapsed(&index.regions()[0]));
    assert!(!state.is_collapsed(&index.regions()[1]));
    assert!(state.is_collapsed(&index.regions()[2]));
    assert_eq!(document.text(), source);
}
