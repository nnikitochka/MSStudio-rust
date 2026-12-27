//! Нативная цветовая панель и владение вводом, отдельно от редактора и терминала.

mod controls;
mod font_preview;
mod scene;

pub(in crate::ui) use font_preview::FontPreview;

use std::{borrow::Cow, ops::Range};

use eframe::egui::{
    self, Align, Key as Keyboard, Layout, Modifiers, Rect, RichText, ScrollArea, TextBuffer,
    TextEdit, Ui,
    text::{CCursor, CCursorRange, CharIndex},
    vec2,
};
use msstudio_app::color_workbench::{
    self as cw, Action, CopyKind, DeveloperOutput, Issue, JsonTarget, Mode, Model, Notice,
};

use super::{
    Studio,
    tool_windows::Heading,
    widgets::{color, header_divider, section},
};
use crate::{
    localization::{Key, Localization},
    presentation::{Action as AppAction, ColorsModel},
    theme::Palette,
};

impl Studio {
    pub(super) fn colors_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        panel: &ColorsModel,
        actions: &mut Vec<AppAction>,
        commands: &mut Vec<Action>,
    ) {
        let local = self.localization;
        let mut ui = section(ui, "colors-pane", rect, Layout::top_down(Align::Min));
        let header = self.tool_window_heading(
            &mut ui,
            rect,
            Heading {
                title: local.text(Key::ColorWorkbench),
                hide: panel.hide,
                focus: panel.focus,
                maximize: panel.maximize,
                active: panel.active,
                title_width: Some(84.),
            },
            actions,
        );
        header_divider(&ui, header, self.palette);
        let body = rect.with_min_y(header.bottom());
        if !body.is_positive() {
            return;
        }
        if !panel.active
            && ui.is_enabled()
            && ui.input(|input| {
                input.pointer.any_pressed()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|point| body.contains(point))
            })
        {
            actions.push(panel.focus);
        }
        let mut ui = section(&mut ui, "colors-body", body, Layout::top_down(Align::Min));
        let model = &panel.content;
        let font = ui
            .is_enabled()
            .then(|| self.color_workbench_font.ready())
            .flatten();
        ui.spacing_mut().item_spacing = vec2(7., 6.);
        ScrollArea::vertical()
            .id_salt("colors-scroll")
            .auto_shrink([false, false])
            .show(&mut ui, |ui| {
                egui::Frame::new().inner_margin(10.).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (mode, key) in [
                            (Mode::Gradient, Key::ColorGradient),
                            (Mode::MiniMessage, Key::ColorMini),
                        ] {
                            if ui
                                .selectable_label(model.mode == mode, local.text(key))
                                .clicked()
                                && model.mode != mode
                            {
                                commands.push(Action::Mode(mode));
                            }
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                model.can_undo,
                                egui::Button::new(local.text(Key::ColorUndo)),
                            )
                            .clicked()
                        {
                            commands.push(Action::Undo);
                        }
                        if ui
                            .add_enabled(
                                model.can_redo,
                                egui::Button::new(local.text(Key::ColorRedo)),
                            )
                            .clicked()
                        {
                            commands.push(Action::Redo);
                        }
                    });
                    if let Some(notice) = model.notice {
                        let key = match notice {
                            Notice::Limit => Key::ColorLimit,
                            Notice::InvalidFormat => Key::ColorInvalidFormat,
                            Notice::InvalidPreset => Key::ColorInvalidPreset,
                            Notice::DecodeApproximate => Key::ColorDecodeApproximate,
                            Notice::DecodePresetApproximate => Key::ColorDecodePresetApproximate,
                            Notice::EmptySelection => Key::ColorEmptySelection,
                            Notice::UnsupportedShare => Key::ColorUnsupportedShare,
                        };
                        ui.label(RichText::new(local.text(key)).color(color(self.palette.warning)));
                    }
                    ui.separator();
                    if model.mode == Mode::Gradient {
                        controls::gradient(ui, model, local, commands);
                        ui.separator();
                    }
                    if ui.available_width() >= 760. {
                        ui.columns(2, |cols| {
                            source_column(
                                &mut cols[0],
                                panel,
                                local,
                                actions,
                                commands,
                                self.palette,
                            );
                            preview_column(
                                &mut cols[1],
                                model,
                                local,
                                commands,
                                font,
                                self.palette,
                            );
                        });
                    } else {
                        source_column(ui, panel, local, actions, commands, self.palette);
                        preview_column(ui, model, local, commands, font, self.palette);
                    }
                    ui.separator();
                    match model.mode {
                        Mode::Gradient => {
                            controls::gradient_options(ui, model, local, commands);
                            controls::presets(ui, model, local, commands);
                            controls::decode(ui, local, commands);
                        }
                        Mode::MiniMessage => controls::placeholders(ui, model, local, commands),
                    }
                    controls::exchange(ui, local, commands);
                });
            });
    }
}

fn source_column(
    ui: &mut Ui,
    panel: &ColorsModel,
    local: Localization,
    actions: &mut Vec<AppAction>,
    commands: &mut Vec<Action>,
    palette: &Palette,
) {
    let model = &panel.content;
    ui.label(RichText::new(local.text(Key::ColorSource)).strong());

    let id = egui::Id::unique(("colors-source", model.mode == Mode::Gradient));
    let selection_id = id.with("selection");
    let cursor = ui.memory(|memory| memory.has_focus(id));
    // Мы храним одну ограниченную историю для текста и оформления. Встроенный
    // undoer не должен держать вторую копию или отменять правки без стилей.
    if panel.active
        && cursor
        && ui.input_mut(|input| {
            input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Keyboard::Z)
        })
    {
        commands.push(Action::Redo);
    }
    if panel.active
        && cursor
        && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Keyboard::Z))
    {
        commands.push(Action::Undo);
    }
    let marker = id.with("revision");
    let last = ui.data_mut(|data| data.get_temp::<u64>(marker));
    if last != Some(model.revision) {
        if let Some(selection) = model.selected_range.clone()
            && let Some(prefix) = model.source.get(..selection.start)
            && let Some(selected) = model.source.get(selection)
        {
            let from = prefix.chars().count();
            let to = from + selected.chars().count();
            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(from),
                CCursor::new(to),
            )));
            state.store(ui.ctx(), id);
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        ui.data_mut(|data| data.insert_temp(marker, model.revision));
    }
    let mut buffer = DraftBuffer(Cow::Borrowed(&model.source));
    let out = egui::Frame::new()
        .fill(color(palette.alternate))
        .stroke(egui::Stroke::new(1., color(palette.outline)))
        .corner_radius(4.)
        .inner_margin(3.)
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt(id.with("scroll"))
                .max_height(122.)
                .show(ui, |ui| {
                    TextEdit::multiline(&mut buffer)
                        .id(id)
                        .frame(egui::Frame::NONE)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(ui.available_width())
                        .desired_rows(3)
                        .show(ui)
                })
                .inner
        })
        .inner;
    let response = &out.response;
    if response.clicked() || response.gained_focus() {
        actions.push(panel.focus);
    }

    let text = buffer.as_str();
    let changed = text != model.source.as_ref();
    let outside = ui.input(|input| {
        (input.pointer.any_down() || input.pointer.any_released())
            && input
                .pointer
                .interact_pos()
                .is_some_and(|point| !response.rect.contains(point))
    });
    if (response.has_focus() && !outside || changed)
        && let Some(range) = out.cursor_range
    {
        let [start, end] = range.sorted_cursors();
        let byte = |index| {
            text.char_indices()
                .nth(index)
                .map_or(text.len(), |(byte, _)| byte)
        };
        let selection = byte(start.index.into())..byte(end.index.into());
        let revision = model.revision.wrapping_add(u64::from(changed));
        ui.data_mut(|data| data.insert_temp(selection_id, (revision, selection)));
    }
    let cursor_selection = ui
        .data_mut(|data| data.get_temp::<(u64, Range<usize>)>(selection_id))
        .filter(|(revision, _)| *revision == model.revision)
        .map_or_else(
            || model.source.len()..model.source.len(),
            |(_, saved)| saved,
        );
    if response.changed() {
        let mut state = out.state;
        state.clear_undoer();
        state.store(ui.ctx(), id);
    }
    if let Cow::Owned(text) = buffer.0
        && changed
    {
        commands.push(Action::Source {
            revision: model.revision,
            mode: model.mode,
            text,
        });
    }
    controls::styles(ui, model, cursor_selection, local, commands);
}

fn preview_column(
    ui: &mut Ui,
    model: &Model,
    local: Localization,
    commands: &mut Vec<Action>,
    font: Option<&font_preview::FontPreviewImage>,
    palette: &Palette,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(local.text(Key::ColorPreview)).strong());
        controls::preview_profile(ui, model, local, commands);
    });
    scene::draw(ui, model, &local, font);
    match model.mode {
        Mode::Gradient => {
            let result = model
                .gradient_result
                .as_ref()
                .and_then(|result| result.output.as_deref());
            ui.horizontal_wrapped(|ui| {
                ui.label(local.text(Key::ColorResult));
                if ui
                    .add_enabled(
                        result.is_some(),
                        egui::Button::new(local.text(Key::ColorCopy)),
                    )
                    .clicked()
                {
                    commands.push(Action::Copy(CopyKind::Output));
                }
                if ui.button(local.text(Key::ColorToMini)).clicked() {
                    commands.push(Action::ToMiniMessage);
                }
                controls::format(ui, model, local, commands);
            });
            if let Some(value) = result {
                output(ui, value, local, palette);
            }
        }
        Mode::MiniMessage => {
            let analysis = model.mini_result.as_ref();
            if let Some(data) = analysis {
                for issue in &data.analysis.issues {
                    ui.label(
                        RichText::new(local.text(match issue {
                            Issue::Limit => Key::ColorLimit,
                            Issue::RecursivePlaceholder => Key::ColorRecursivePlaceholder,
                            Issue::UnsupportedTag => Key::ColorUnsupportedTag,
                            Issue::InvalidArgument => Key::ColorInvalidFormat,
                        }))
                        .small(),
                    );
                }
            }
            ui.collapsing(local.text(Key::ColorDeveloper), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (tab, text) in [
                        (DeveloperOutput::Source, Key::ColorSource),
                        (DeveloperOutput::Json, Key::ColorJson),
                        (DeveloperOutput::Tree, Key::ColorTree),
                    ] {
                        if ui
                            .selectable_label(tab == model.developer, local.text(text))
                            .clicked()
                        {
                            commands.push(Action::Developer(tab));
                        }
                    }
                });
                match model.developer {
                    DeveloperOutput::Source => {
                        ui.horizontal_wrapped(|ui| {
                            copy(ui, local, Key::ColorCopy, CopyKind::MiniRaw, commands);
                            copy(
                                ui,
                                local,
                                Key::ColorCopyEscaped,
                                CopyKind::MiniEscaped,
                                commands,
                            );
                        });
                    }
                    DeveloperOutput::Json => {
                        ui.horizontal_wrapped(|ui| {
                            for (version, key) in [
                                (JsonTarget::Current, Key::ColorJsonCurrent),
                                (JsonTarget::Legacy, Key::ColorJsonLegacy),
                            ] {
                                if ui
                                    .selectable_label(version == model.target, local.text(key))
                                    .clicked()
                                {
                                    commands.push(Action::JsonTarget(version));
                                }
                            }
                            if analysis.is_some_and(|a| a.json.is_some()) {
                                copy(ui, local, Key::ColorCopy, CopyKind::MiniJson, commands);
                            }
                        });
                        if let Some(value) = analysis.and_then(|a| a.json.as_deref()) {
                            output(ui, value, local, palette);
                        }
                    }
                    DeveloperOutput::Tree => {
                        if let Some(data) = analysis {
                            copy(ui, local, Key::ColorCopy, CopyKind::MiniTree, commands);
                            ScrollArea::vertical()
                                .id_salt("colors-component-tree")
                                .max_height(130.)
                                .show(ui, |ui| {
                                    for row in &data.analysis.tree {
                                        ui.horizontal(|ui| {
                                            ui.add_space(8. * f32::from(row.depth));
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&row.tag).monospace(),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    }
                                });
                        }
                    }
                }
            });
        }
    }
}

fn output(ui: &mut Ui, value: &str, local: Localization, palette: &Palette) {
    // Полный результат доступен через кнопку копирования. В кадре
    // рисуется только ограниченный фрагмент, даже для больших JSON.
    let mut text = &value[..value.floor_char_boundary(value.len().min(4096))];
    if text.len() != value.len() {
        ui.label(RichText::new(local.text(Key::ColorOutputClipped)).small());
    }
    egui::Frame::new()
        .fill(color(palette.alternate))
        .stroke(egui::Stroke::new(1., color(palette.outline)))
        .corner_radius(4.)
        .inner_margin(3.)
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("colors-result")
                .max_height(96.)
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut text)
                            .frame(egui::Frame::NONE)
                            .font(egui::TextStyle::Monospace)
                            .desired_rows(2)
                            .desired_width(ui.available_width()),
                    );
                });
        });
}

fn copy(ui: &mut Ui, local: Localization, key: Key, kind: CopyKind, commands: &mut Vec<Action>) {
    if ui.button(local.text(key)).clicked() {
        commands.push(Action::Copy(kind));
    }
}

struct DraftBuffer<'a>(Cow<'a, str>);

impl TextBuffer for DraftBuffer<'_> {
    fn is_mutable(&self) -> bool {
        true
    }
    fn as_str(&self) -> &str {
        &self.0
    }
    fn insert_text(&mut self, text: &str, at: CharIndex) -> usize {
        let offset = self.byte_index_from_char_index(at);
        let capacity = cw::MAX_SOURCE_BYTES.saturating_sub(self.0.len());
        let inserted = &text[..text.floor_char_boundary(capacity.min(text.len()))];
        self.0.to_mut().insert_str(offset.into(), inserted);
        inserted.chars().count()
    }
    fn delete_char_range(&mut self, range: Range<CharIndex>) {
        let start = usize::from(self.byte_index_from_char_index(range.start));
        let end = usize::from(self.byte_index_from_char_index(range.end));
        if start < end {
            self.0.to_mut().replace_range(start..end, "");
        }
    }
    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<DraftBuffer<'static>>()
    }
}
