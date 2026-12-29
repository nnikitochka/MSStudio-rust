use super::*;
use msstudio_editor::text_colors::Color;

fn source(state: &mut Workbench, text: &str) {
    state.dispatch(Action::Source {
        revision: state.revision,
        text: text.into(),
    });
}

#[test]
fn one_document_applies_palette_and_rich_styles_in_one_history() {
    let mut state = Workbench::new();
    source(&mut state, "Ёж 😀");
    state.dispatch(Action::Style {
        revision: state.revision,
        range: 0..9,
        markup: Markup::Decoration(Decoration::Bold),
    });
    assert_eq!(&*state.model().source, "<bold>Ёж 😀</bold>");
    let source = state.model().source;
    state.dispatch(Action::SetStop(0, Stop::new(0, [255, 0, 0])));
    assert_eq!(state.model().source, source);
    let result = state.model().result.unwrap();
    assert_eq!(
        result.analysis.runs.first().unwrap().style.foreground,
        Some(Color::Rgb([255, 0, 0]))
    );
    assert!(result.analysis.runs.iter().all(|r| r.style.bold));
    state.dispatch(Action::Undo);
    assert_eq!(state.model().source, source);
    state.dispatch(Action::Undo);
    assert_eq!(&*state.model().source, "Ёж 😀");
}

#[test]
fn export_blocks_losing_events_and_one_range_uses_selected_text() {
    let mut state = Workbench::new();
    state.dispatch(Action::ClearGradient);
    source(&mut state, "A <click:run_command:'/x'>Б</click>");
    let raw = state.model().source;
    let from = raw.find('Б').unwrap();
    state.dispatch(Action::ApplyGradient {
        revision: state.revision,
        range: from..from + 2,
    });
    let data = state.model().result.unwrap();
    assert!(data.analysis.runs.last().unwrap().events.click.is_some());
    assert_eq!(data.analysis.runs.first().unwrap().style.foreground, None);
    assert!(
        data.minimessage
            .as_ref()
            .unwrap()
            .contains("<click:run_command:'/x'>")
    );
    let mut options = state.model().gradient.options;
    options.format = OutputFormat::AmpersandRgb;
    state.dispatch(Action::Export(options));
    assert!(state.model().export_blocked);
    assert!(state.model().result.unwrap().output.is_none());
    assert!(matches!(
        state.dispatch(Action::Copy(CopyKind::Output)),
        Outcome::Error(Notice::IncompatibleOutput)
    ));
    assert!(matches!(
        state.dispatch(Action::Copy(CopyKind::MiniJson)),
        Outcome::Clipboard(_)
    ));
}

#[test]
fn legacy_gradient_share_uses_srgb_in_preview_and_copied_output() {
    let mut state = Workbench::new();
    let share = concat!(
        "https://www.birdflop.com/resources/rgb/?text=ABC&gradientType=oklch",
        "&colors=%5B%7B%22pos%22%3A0%2C%22hex%22%3A%22%23ff0000%22%7D",
        "%2C%7B%22pos%22%3A100%2C%22hex%22%3A%22%2300ff00%22%7D%5D",
    );
    assert!(matches!(
        state.dispatch(Action::OpenShare(share.into())),
        Outcome::Changed
    ));
    let before = state.model();
    assert_eq!(before.gradient.gradient.space(), ColorSpace::Rgb);
    let preview = before.result.unwrap();
    let middle = |snapshot: &ResultSnapshot| {
        snapshot
            .analysis
            .runs
            .iter()
            .find(|run| run.range.contains(&1))
            .unwrap()
            .style
            .foreground
    };
    assert_eq!(middle(&preview), Some(Color::Rgb([128, 128, 0])));

    let mut options = before.gradient.options;
    options.format = OutputFormat::Json;
    state.dispatch(Action::Export(options));
    let after = state.model();
    let result = after.result.unwrap();
    assert_eq!(middle(&result), middle(&preview));
    assert_ne!(result.output, preview.output);
    assert_eq!(result.output, result.json);
    assert!(matches!(
        state.dispatch(Action::Copy(CopyKind::Output)),
        Outcome::Clipboard(text) if result.output.as_deref() == Some(text.as_str())
    ));

    state.dispatch(Action::Undo);
    assert_eq!(state.model().gradient.gradient.space(), ColorSpace::Rgb);
    state.dispatch(Action::Redo);
    assert_eq!(state.model().gradient.gradient.space(), ColorSpace::Rgb);
}

#[test]
fn lore_projection_and_placeholders_do_not_change_source_or_export() {
    let mut state = Workbench::new();
    source(&mut state, "<red>A\\nB");
    let raw = state.model().source;
    let json = state.model().result.unwrap().json.clone();
    state.dispatch(Action::Preview(Scene::Lore));
    let result = state.model().result.unwrap();
    assert_eq!(result.analysis.text, "A\nB");
    assert_eq!(result.json, json);
    assert_eq!(state.model().source, raw);
    assert!(
        !result
            .analysis
            .tree
            .iter()
            .any(|row| row.tag.contains("reset"))
    );
}
#[test]
fn paint_revision_does_not_invalidate_source_selection_and_drag_is_one_undo() {
    let mut state = Workbench::new();
    source(&mut state, "АБВГ");
    let revision = state.model().revision;
    state.dispatch(Action::ApplyGradient {
        revision,
        range: 2..6,
    });
    assert_eq!(state.model().revision, revision);
    let before = state.model().gradient.gradient;
    state.dispatch(Action::BeginPaletteGesture);
    for n in 1..90 {
        state.dispatch(Action::SetStop(0, Stop::new(0, [n, 0, 0])));
    }
    state.dispatch(Action::EndPaletteGesture);
    assert_eq!(state.model().revision, revision);
    state.dispatch(Action::Undo);
    assert_eq!(state.model().gradient.gradient, before);
    state.dispatch(Action::Style {
        revision,
        range: 2..6,
        markup: Markup::Decoration(Decoration::Bold),
    });
    assert_eq!(&*state.model().source, "А<bold>БВ</bold>Г");
}

#[test]
fn invalid_remapped_escape_deactivates_effect_without_corrupting_source() {
    let mut state = Workbench::new();
    source(&mut state, r"a\b");
    state.dispatch(Action::ApplyGradient {
        revision: state.revision,
        range: 2..3,
    });
    let before = state.model().result.unwrap();
    let exported = before.minimessage.as_ref().unwrap();
    assert_eq!(
        mini::analyse(exported, &[], JsonTarget::Current).text,
        r"a\b"
    );
    source(&mut state, r"a\<");
    let model = state.model();
    assert!(!model.gradient_active);
    assert_eq!(model.notice, Some(Notice::InvalidSelection));
    assert_eq!(&*model.source, r"a\<");
    assert_eq!(model.result.unwrap().analysis.text, "a<");
}

#[test]
fn manual_color_toggle_restores_gradient_and_clear_cannot_spread_events() {
    let mut state = Workbench::new();
    source(&mut state, "AB");
    state.dispatch(Action::ApplyGradient {
        revision: state.revision,
        range: 0..2,
    });
    let first = state.model().result.unwrap().analysis.runs[0]
        .style
        .foreground;
    let last = state
        .model()
        .result
        .unwrap()
        .analysis
        .runs
        .last()
        .unwrap()
        .style
        .foreground;
    state.dispatch(Action::Style {
        revision: state.revision,
        range: 0..1,
        markup: Markup::Color([255, 0, 0]),
    });
    assert_eq!(
        state.model().result.unwrap().analysis.runs[0]
            .style
            .foreground,
        Some(Color::Rgb([255, 0, 0]))
    );
    assert_eq!(
        state
            .model()
            .result
            .unwrap()
            .analysis
            .runs
            .last()
            .unwrap()
            .style
            .foreground,
        last
    );
    let selected = state.model().selected_range.unwrap();
    state.dispatch(Action::Style {
        revision: state.revision,
        range: selected,
        markup: Markup::Color([255, 0, 0]),
    });
    assert_eq!(&*state.model().source, "AB");
    assert_eq!(
        state.model().result.unwrap().analysis.runs[0]
            .style
            .foreground,
        first
    );
    source(&mut state, "<red><click:run_command:'/x'>A</red>B");
    let previous = state.model().source;
    assert!(matches!(
        state.dispatch(Action::ClearFormatting),
        Outcome::Error(Notice::InvalidSelection)
    ));
    assert_eq!(state.model().source, previous);
}

#[test]
fn lore_defaults_do_not_replace_the_gradient_colors() {
    let mut state = Workbench::new();
    source(&mut state, "A\nB");
    let before = state.model().result.unwrap();
    state.dispatch(Action::Preview(Scene::Lore));
    let after = state.model().result.unwrap();
    let endpoints = |analysis: &Analysis| {
        [
            analysis.runs.first().unwrap().style.foreground,
            analysis.runs.last().unwrap().style.foreground,
        ]
    };
    assert_eq!(endpoints(&before.analysis), endpoints(&after.analysis));
    assert_eq!(before.minimessage, after.minimessage);
    assert_eq!(before.json, after.json);
}
#[test]
fn escaped_newline_uses_same_palette_as_exported_visible_characters() {
    let mut state = Workbench::new();
    source(&mut state, r"AB\nCD");
    let preview = state.model().result.unwrap();
    assert_eq!(preview.analysis.text, "AB\nCD");
    let raw_output = preview.minimessage.as_ref().unwrap();
    assert!(raw_output.contains("\\n"));
    let canonical = mini::analyse(raw_output, &[], JsonTarget::Current);
    let non_break_colors = |value: &Analysis, chars: &str| {
        value
            .text
            .char_indices()
            .filter(|(_, c)| chars.contains(*c))
            .map(|(i, _)| {
                value
                    .runs
                    .iter()
                    .find(|r| r.range.contains(&i))
                    .unwrap()
                    .style
                    .foreground
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        non_break_colors(&canonical, "ABCD"),
        non_break_colors(&preview.analysis, "ABCD")
    );
    state.dispatch(Action::Preview(Scene::Lore));
    assert_eq!(
        non_break_colors(&state.model().result.unwrap().analysis, "ABCD"),
        non_break_colors(&preview.analysis, "ABCD")
    );
}

#[test]
fn lore_keeps_the_literal_tag_text_and_breaks_its_visible_line_only() {
    let mut state = Workbench::new();
    state.dispatch(Action::ClearGradient);
    let raw = r"\<hover:'A\nB'> <hover:show_text:'X\nY'>Z</hover>";
    source(&mut state, raw);
    state.dispatch(Action::Preview(Scene::Lore));
    let model = state.model();
    assert_eq!(&*model.source, raw);
    let result = model.result.unwrap();
    assert_eq!(result.analysis.text, "<hover:'A\nB'> Z");
    assert_eq!(result.minimessage.as_deref(), Some(raw));
}
