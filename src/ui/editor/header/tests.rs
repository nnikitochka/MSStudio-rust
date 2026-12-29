use eframe::egui::{Context, RawInput, Shape};

use super::*;
use crate::{
    ui::{editor::test_fixture, test_support::HeadlessContextExt},
    workspace::FileId,
};

#[test]
fn mode_actions_fit_even_when_markdown_and_large_file_controls_coexist() {
    let context = Context::default();
    let localization = Localization::russian();
    let studio = Studio::demo(&context, localization, false, false, false);
    let mut model = studio.presentation.model().editor;
    let (_, mut markdown) = test_fixture::editor("# Пример\n", "guide.md", true);
    markdown.id = FileId::Live(24);
    let owner = surface::widget_id(markdown.epoch, markdown.id, markdown.generation);
    model.document = Some(markdown);
    model.full_mode = Some((FileId::Live(24), true));

    for (width, keys) in [
        (
            600.,
            &[
                Key::MarkdownSource,
                Key::MarkdownLive,
                Key::LargeTextEconomic,
            ][..],
        ),
        (
            280.,
            &[Key::MarkdownSourceShort, Key::LargeTextEconomicShort],
        ),
        (90., &[]),
    ] {
        let header = Rect::from_min_size(
            eframe::egui::pos2(0., 0.),
            vec2(width, metrics::TAB_HEADER_HEIGHT),
        );
        let output = context.run_headless_ui(
            RawInput {
                screen_rect: Some(header),
                ..Default::default()
            },
            |ui| {
                let strip = Strip::new(ui, header, &model, localization);
                let tab_area = strip.tabs(header);
                assert!(tab_area.is_positive() && tab_area.right() <= strip.area.left());
                assert!(header.contains_rect(strip.area));
                let mut actions = Vec::new();
                assert!(!strip.show(&studio, ui, &mut actions));
                assert!(actions.is_empty());
            },
        );
        let mut row = output.shapes.iter().filter_map(|clip| {
            let Shape::Text(text) = &clip.shape else {
                return None;
            };
            let rect = text.galley.rect.translate(text.pos.to_vec2());
            (rect.top() < header.bottom()).then_some((text.galley.text(), rect, clip.clip_rect))
        });
        if keys.is_empty() {
            assert_eq!(row.next().unwrap().0, "⋯");
        } else {
            let labels: Vec<_> = row.collect();
            assert_eq!(labels.len(), keys.len());
            for ((label, bounds, clip), key) in labels.iter().zip(keys) {
                assert_eq!(*label, localization.text(*key));
                assert!(
                    clip.expand(0.5).contains_rect(*bounds),
                    "{label:?}: {bounds:?} за {clip:?}"
                );
            }
            assert!(
                labels
                    .windows(2)
                    .all(|pair| pair[0].1.right() < pair[1].1.left())
            );
        }
        output.drop_without_applying_deltas();
    }

    markdown::set_mode(&context, owner, markdown::Mode::Source);
    let header = Rect::from_min_size(
        eframe::egui::pos2(0., 0.),
        vec2(280., metrics::TAB_HEADER_HEIGHT),
    );
    let output = context.run_headless_ui(
        RawInput {
            screen_rect: Some(header),
            ..Default::default()
        },
        |ui| {
            Strip::new(ui, header, &model, localization).show(&studio, ui, &mut Vec::new());
        },
    );
    assert!(output.shapes.iter().any(|clip| {
        matches!(&clip.shape, Shape::Text(text)
            if text.galley.text() == localization.text(Key::MarkdownLiveShort))
    }));
    output.drop_without_applying_deltas();
}
