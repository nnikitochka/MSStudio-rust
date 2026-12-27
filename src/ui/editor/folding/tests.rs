use super::*;
use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};
use eframe::egui::{Context, RawInput};

#[test]
fn collapsed_row_contains_exact_visible_suffix_and_atomic_source_mapping() {
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let source = "{ \"items\": [\n  1,\n  2\n], \"next\": \"ключ🚀\" }\n";
    let (mut workspace, mut active) =
        super::super::test_fixture::editor(source, "probe.json", true);
    let view = workspace.editor_folding(active.id).unwrap();
    let id = view
        .index
        .regions()
        .iter()
        .position(|r| {
            matches!(
                r.label,
                FoldLabel::Collection {
                    style: CollectionStyle::JsonArray,
                    ..
                }
            )
        })
        .unwrap();
    assert!(workspace.toggle_editor_fold(
        active.id,
        active.epoch,
        active.generation,
        view.revision,
        view.index.token(),
        id
    ));
    active.folding = workspace.editor_folding(active.id);
    let range = active
        .folding
        .as_ref()
        .unwrap()
        .projection
        .effective_regions()
        .next()
        .unwrap()
        .range();
    assert_eq!(row_count(&active), 2);
    ctx.run_ui(RawInput::default(), |ui| {
        let line = layout(
            ui.painter(),
            &active,
            0,
            None,
            None,
            &ISLAND_DARK.editor,
            Localization::russian(),
        );
        let map = line.fold_map().unwrap();
        assert!(line.galley.text().contains("next"));
        assert!(line.galley.text().contains("ключ🚀"));
        assert_eq!(map.last, 3);
        let rendered = line.galley.text();
        let (placeholder, glyphs) = map.placeholders().next().unwrap();
        assert_eq!(placeholder, range);
        assert_eq!(map.hit(glyphs.start, rendered).0, range.start);
        assert_eq!(map.hit(glyphs.end - 1, rendered).0, range.end);
        assert!(map.glyph(glyphs.start, rendered).is_none());
        assert!(map.cursor(range.start + 1, rendered).is_none());
        let suffix = source.find("ключ🚀").unwrap();
        let index = map.cursor(suffix, rendered).unwrap();
        assert_eq!(map.hit(index, rendered).0, suffix);
        assert_eq!(map.glyph(index, rendered), Some(suffix));
        assert!(!line.range_rects(range.clone(), Pos2::ZERO, 0.).is_empty());
        let allocated = Rect::from_min_size(Pos2::ZERO, vec2(line.galley.size().x, line.height()));
        assert_eq!(
            line.unwrapped_row_band(allocated),
            Some(allocated.y_range())
        );
        assert!(map.source_glyph_index(range.start + 1, rendered).is_none());
        assert!(matches!(
            expand_action(&active, range.clone()),
            Some(Action::ExpandFold(..))
        ));
    })
    .drop_without_applying_deltas();
    assert_eq!(active.document.text.as_ref(), source);
    // Pending analysis may clear the whole FoldView at the same revision.
    ctx.run_ui(RawInput::default(), |ui| {
        let owner = egui::Id::unique("fold-scroll-regression");
        remember_scroll(ui, &active, owner, None, 12.);
        active.folding = None;
        assert!(restored_y(ui, &active, owner, None).is_some());
        remember_scroll(ui, &active, owner, None, 30.);
        assert!(restored_y(ui, &active, owner, None).is_none());
    })
    .drop_without_applying_deltas();
}
