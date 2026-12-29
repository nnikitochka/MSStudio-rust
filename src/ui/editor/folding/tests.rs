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

#[test]
fn grouped_number_hit_reveals_raw_and_setting_does_not_change_source() {
    use crate::ui::editor::test_fixture;
    use msstudio::editor_engine::Selection;
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let source = "ключ: -128000.25e+3\nother: 9000000\n";
    let (mut workspace, mut active) = test_fixture::editor(source, "probe.yml", true);
    let raw = source.find("-128000.25e+3").unwrap();
    let boundary = raw + 4;
    let draw = |ui: &egui::Ui, active: &EditorDocument| {
        layout(
            ui.painter(),
            active,
            0,
            None,
            None,
            &ISLAND_DARK.editor,
            Localization::russian(),
        )
    };
    ctx.run_ui(RawInput::default(), |ui| {
        let line = draw(ui, &active);
        assert_eq!(line.galley.text(), "ключ: -128,000.25e+3");
        let map = line.fold_map().unwrap();
        let comma = line.galley.text()[..line.galley.text().find(',').unwrap()]
            .chars()
            .count();
        assert_eq!(map.glyph(comma, line.galley.text()), None);
        assert_eq!(map.hit(comma, line.galley.text()).0, boundary);
        assert_eq!(map.hit(comma + 1, line.galley.text()).0, boundary);
        let rect = glyph_rects(&line.galley, comma..comma + 1, Pos2::ZERO)[0];
        for factor in [0.2, 0.8] {
            let click = egui::pos2(rect.left() + rect.width() * factor, rect.center().y);
            assert_eq!(line.hit(click, Pos2::ZERO).0, boundary);
            assert_eq!(
                line.number_at_separator(click, Pos2::ZERO),
                Some(raw..raw + "-128000.25e+3".len())
            );
        }
        assert_eq!(map.cursor(boundary, line.galley.text()), Some(comma + 1));
        assert_eq!(
            map.source_glyph_index(boundary, line.galley.text()),
            Some(comma + 1)
        );
        let selected = line.range_rects(raw..boundary, Pos2::ZERO, 0.);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].right(), rect.left());
    })
    .drop_without_applying_deltas();
    test_fixture::select(&mut workspace, &mut active, Selection::caret(boundary));
    // Временная модальная блокировка не меняет раскрытие текущего числа.
    active.editable = false;
    ctx.run_ui(RawInput::default(), |ui| {
        assert_eq!(draw(ui, &active).galley.text(), "ключ: -128000.25e+3");
        let other = layout(
            ui.painter(),
            &active,
            1,
            None,
            None,
            &ISLAND_DARK.editor,
            Localization::russian(),
        );
        assert_eq!(other.galley.text(), "other: 9,000,000");
    })
    .drop_without_applying_deltas();
    test_fixture::select(&mut workspace, &mut active, Selection::caret(0));
    crate::ui::widgets::apply_appearance(
        &ctx,
        msstudio::appearance::AppearanceSettings {
            group_numeric_literals: false,
            ..Default::default()
        },
    );
    ctx.run_ui(RawInput::default(), |ui| {
        assert_eq!(draw(ui, &active).galley.text(), "ключ: -128000.25e+3");
    })
    .drop_without_applying_deltas();
    assert_eq!(active.document.text.as_ref(), source);
}

#[test]
fn grouped_number_backdrop_matches_inline_preview_and_disappears_only_with_projection() {
    use crate::ui::{editor::test_fixture, test_support::HeadlessContextExt};
    use egui::{Color32, CornerRadius, Shape, epaint::RectShape};
    use msstudio::editor_engine::Selection;

    fn gather(shape: &Shape, marks: &mut Vec<RectShape>) {
        match shape {
            // Существующий оттенок подложки текстового inlay Islands Dark.
            Shape::Rect(rect) if rect.fill == Color32::from_rgb(38, 39, 41) => {
                marks.push(rect.clone());
            }
            Shape::Vec(group) => group.iter().for_each(|shape| gather(shape, marks)),
            _ => {}
        }
    }

    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let source = "amount: 128000\nother: -9000000\n";
    let (mut workspace, mut active) = test_fixture::editor(source, "x.yml", true);
    let draw = |active: &EditorDocument, physical: usize, inline_only: bool| {
        let mut expected = Vec::new();
        let output = ctx.run_headless_ui(RawInput::default(), |ui| {
            let line = layout(
                ui.painter(),
                active,
                physical,
                None,
                None,
                &ISLAND_DARK.editor,
                Localization::russian(),
            );
            let row = Rect::from_min_size(egui::pos2(40., 80.), vec2(400., line.height()));
            if let Some(map) = line.fold_map() {
                for part in map
                    .parts
                    .iter()
                    .filter(|part| matches!(part.kind, PartKind::GroupedNumber(_)))
                {
                    expected.extend(
                        glyph_rects(&line.galley, part.glyphs.clone(), line.origin(row, 0.))
                            .into_iter()
                            .map(|rect| {
                                rect.with_min_y(row.top() + 2.)
                                    .with_max_y(row.bottom() - 2.)
                            }),
                    );
                }
            }
            if inline_only {
                line.decorate_inline_previews(ui.painter(), row);
            } else {
                line.decorate(ui.painter(), row, false);
            }
        });
        let mut marks = Vec::new();
        for shape in &output.shapes {
            gather(&shape.shape, &mut marks);
        }
        assert_eq!(
            marks.iter().map(|mark| mark.rect).collect::<Vec<_>>(),
            expected
        );
        assert!(
            marks
                .iter()
                .all(|mark| mark.corner_radius == CornerRadius::same(4))
        );
        marks.len()
    };
    assert_eq!(draw(&active, 0, false), 1);
    test_fixture::select(
        &mut workspace,
        &mut active,
        Selection::caret(source.find("128000").unwrap() + 3),
    );
    active.editable = false;
    assert_eq!(draw(&active, 0, false), 0);
    assert_eq!(draw(&active, 1, true), 1);
    test_fixture::select(&mut workspace, &mut active, Selection::caret(0));
    assert_eq!(draw(&active, 0, false), 1);
    crate::ui::widgets::apply_appearance(
        &ctx,
        msstudio::appearance::AppearanceSettings {
            group_numeric_literals: false,
            ..Default::default()
        },
    );
    assert_eq!(draw(&active, 0, false), 0);
    assert_eq!(draw(&active, 1, true), 0);
    assert_eq!(active.document.text.as_ref(), source);
}

#[test]
fn grouped_number_shares_folded_visible_source_without_touching_hidden_values() {
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let source = "{\"items\": [\n  999999,\n  2\n], \"next\": -1234567}\n";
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
        assert_eq!(line.fold_map().unwrap().placeholders().count(), 1);
        assert!(!line.galley.text().contains("999,999"));
        assert!(line.galley.text().contains("-1,234,567"));
        let raw = source.find("-1234567").unwrap();
        let map = line.fold_map().unwrap();
        for byte in raw..raw + 8 {
            let glyph = map.source_glyph_index(byte, line.galley.text()).unwrap();
            assert_eq!(map.glyph(glyph, line.galley.text()), Some(byte));
        }
    })
    .drop_without_applying_deltas();
    assert_eq!(active.document.text.as_ref(), source);
}
