//! Нативная цветовая панель и владение вводом, отдельно от редактора и терминала.

mod controls;
mod font_preview;
mod scene;

pub(in crate::ui) use font_preview::FontPreview;

use std::{borrow::Cow, ops::Range};

use eframe::egui::{
    self, Align, Key as Keyboard, Layout, Rect, RichText, ScrollArea, TextBuffer, TextEdit, Ui,
    text::{CCursor, CCursorRange, CharIndex},
    vec2,
};
use msstudio_app::color_workbench::{
    self as cw, Action, CopyKind, DeveloperOutput, Issue, Model, Notice, OutputFormat,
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
        let model = &panel.content;
        let font = self
            .color_workbench_font
            .with_bundle(self.color_preview.loaded_bundle());
        let padding = if body.width() >= 220. { 10 } else { 5 };
        let source_rows = if body.height() >= 280. { 3 } else { 2 };
        let mut view = section(&mut ui, "colors-body", body, Layout::top_down(Align::Min));
        view.spacing_mut().item_spacing = vec2(7., 6.);
        ScrollArea::vertical()
            .id_salt("colors-scroll")
            .auto_shrink([false, false])
            .show(&mut view, |ui| {
                egui::Frame::new().inner_margin(padding).show(ui, |ui| {
                    if let Some(notice) = model.notice {
                        let key = match notice {
                            Notice::Limit => Key::ColorLimit,
                            Notice::InvalidFormat => Key::ColorInvalidFormat,
                            Notice::DecodeApproximate => Key::ColorDecodeApproximate,
                            Notice::EmptySelection => Key::ColorEmptySelection,
                            Notice::UnsupportedShare => Key::ColorUnsupportedShare,
                            Notice::IncompatibleOutput => Key::ColorExportIncompatible,
                            Notice::InvalidSelection => Key::ColorInvalidSelection,
                        };
                        ui.label(RichText::new(local.text(key)).color(color(self.palette.warning)));
                    }
                    workbench_columns(
                        ui,
                        commands,
                        |ui, commands| {
                            let selected = source_column(
                                ui,
                                panel,
                                local,
                                actions,
                                commands,
                                self.palette,
                                source_rows,
                            );
                            controls::styles(ui, model, selected.clone(), local, commands);
                            ui.separator();
                            controls::gradient(ui, model, selected, local, commands);
                        },
                        |ui, commands| {
                            preview_column(ui, model, local, commands, font, self.palette);
                        },
                    );
                    ui.separator();
                    controls::gradient_options(ui, model, local, commands);
                    controls::placeholders(ui, model, local, commands);
                    developer(ui, model, local, commands, self.palette);
                    controls::decode(ui, local, commands);
                    controls::exchange(ui, local, commands);
                });
            });
    }
}

const SOURCE_MIN_WIDTH: f32 = 290.;
const PREVIEW_MIN_WIDTH: f32 = 270.;
const COLUMN_GAP: f32 = 14.;

fn column_widths(width: f32) -> Option<(f32, f32)> {
    let columns = width - COLUMN_GAP;
    if columns < SOURCE_MIN_WIDTH + PREVIEW_MIN_WIDTH {
        return None;
    }
    let source = (columns * 0.53).clamp(SOURCE_MIN_WIDTH, columns - PREVIEW_MIN_WIDTH);
    Some((source, columns - source))
}

fn workbench_column(ui: &mut Ui, id: &'static str, rect: Rect) -> Ui {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    // max_rect — подсказка для раскладки, его нижняя граница смещается
    // при прокрутке. По вертикали ограничивает окно прокрутки, по
    // горизонтали — сама колонка, чтобы соседки не перекрывались.
    let clip = ui.clip_rect();
    child.set_clip_rect(clip.intersect(Rect::from_x_y_ranges(rect.x_range(), clip.y_range())));
    child
}

fn workbench_columns(
    ui: &mut Ui,
    commands: &mut Vec<Action>,
    source: impl FnOnce(&mut Ui, &mut Vec<Action>),
    preview: impl FnOnce(&mut Ui, &mut Vec<Action>),
) {
    let width = ui.available_width();
    if width <= 0. {
        return;
    }
    let origin = ui.next_widget_position();
    let limit_y = ui.max_rect().bottom();
    let bounds =
        |x, y, width| Rect::from_min_max(egui::pos2(x, y), egui::pos2(x + width, limit_y.max(y)));
    let (source_width, preview_width) = column_widths(width).unwrap_or((width, width));
    let source_rect = bounds(origin.x, origin.y, source_width);
    let alongside = source_width < width;
    let mut source_ui = workbench_column(ui, "colors-source-column", source_rect);
    source(&mut source_ui, commands);
    let source_bottom = source_ui.min_rect().bottom();
    let preview_origin = if alongside {
        egui::pos2(source_rect.right() + COLUMN_GAP, origin.y)
    } else {
        egui::pos2(origin.x, source_bottom + COLUMN_GAP)
    };
    let preview_rect = bounds(preview_origin.x, preview_origin.y, preview_width);
    let mut preview_ui = workbench_column(ui, "colors-preview-column", preview_rect);
    preview(&mut preview_ui, commands);
    let bottom = source_bottom.max(preview_ui.min_rect().bottom());
    // Дочерние области отсекаются до отрисовки. Даже длинная подпись
    // не меняет ширину колонки и не перекрывает её соседку.
    ui.advance_cursor_after_rect(Rect::from_min_max(
        origin,
        egui::pos2(origin.x + width, bottom),
    ));
}

fn source_column(
    ui: &mut Ui,
    panel: &ColorsModel,
    local: Localization,
    actions: &mut Vec<AppAction>,
    commands: &mut Vec<Action>,
    palette: &Palette,
    rows: usize,
) -> Range<usize> {
    let model = &panel.content;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(local.text(Key::ColorSource)).strong());
        for (enabled, action, key) in [
            (model.can_undo, Action::Undo, Key::ColorUndo),
            (model.can_redo, Action::Redo, Key::ColorRedo),
        ] {
            if ui
                .add_enabled(enabled, egui::Button::new(local.text(key)))
                .clicked()
            {
                commands.push(action);
            }
        }
    });

    let id = egui::Id::unique("colors-source");
    let selection_id = id.with("selection");
    let cursor = ui.memory(|memory| memory.has_focus(id));
    // Мы храним одну ограниченную историю для текста и оформления. Встроенный
    // undoer не должен держать вторую копию или отменять правки без стилей.
    if panel.active && cursor {
        use msstudio::keymap::ActionId;
        let bindings = super::keymap::active(ui.ctx());
        ui.input_mut(|input| {
            let mut preceding = None;
            input.events.retain(|event| {
                if preceding
                    .take()
                    .is_some_and(|key| super::keymap::paired_text(key, event))
                {
                    return false;
                }
                let action = if bindings.matches(ActionId::ColorsRedo, event) {
                    Action::Redo
                } else if bindings.matches(ActionId::ColorsUndo, event) {
                    Action::Undo
                } else {
                    // История приложения владеет также снятыми назначениями
                    // штатного TextEdit Undo/Redo: не раскрываем вторую историю.
                    return !matches!(event, egui::Event::Key {
                        key: Keyboard::Z,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.command && !modifiers.alt);
                };
                commands.push(action);
                preceding = match event {
                    egui::Event::Key { key, .. } => Some(*key),
                    _ => None,
                };
                false
            });
        });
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
                .max_height(if rows == 2 { 78. } else { 122. })
                .show(ui, |ui| {
                    TextEdit::multiline(&mut buffer)
                        .id(id)
                        .frame(egui::Frame::NONE)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(ui.available_width())
                        .desired_rows(rows)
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
            text,
        });
    }
    cursor_selection
}

fn preview_column(
    ui: &mut Ui,
    model: &Model,
    local: Localization,
    commands: &mut Vec<Action>,
    font: Option<font_preview::SceneFont<'_>>,
    palette: &Palette,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(local.text(Key::ColorPreview)).strong());
        copy_output(ui, model, local, commands);
    });
    ui.horizontal_wrapped(|ui| controls::preview_profile(ui, model, local, commands));
    scene::draw(ui, model, &local, font);
    if model.gradient.options.format == OutputFormat::Json {
        controls::json_target(ui, model.target, local, commands);
    }
    if let Some(snapshot) = &model.result {
        for issue in &snapshot.analysis.issues {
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
    if model.export_blocked {
        ui.label(
            RichText::new(local.text(Key::ColorExportIncompatible))
                .small()
                .color(color(palette.warning)),
        );
    }
    if let Some(value) = model
        .result
        .as_ref()
        .and_then(|result| result.output.as_deref())
    {
        ui.label(RichText::new(local.text(Key::ColorResult)).strong());
        output(ui, value, local, palette);
    }
}

fn copy_output(ui: &mut Ui, model: &Model, local: Localization, commands: &mut Vec<Action>) {
    let can_copy = !model.export_blocked
        && model
            .result
            .as_ref()
            .is_some_and(|result| result.output.is_some());
    let response = ui.add_enabled(can_copy, egui::Button::new(local.text(Key::ColorCopy)));
    let response = if model.export_blocked {
        response.on_disabled_hover_text(local.text(Key::ColorExportIncompatible))
    } else {
        response
    };
    if response.clicked() {
        commands.push(Action::Copy(CopyKind::Output));
    }
}

fn developer(
    ui: &mut Ui,
    model: &Model,
    local: Localization,
    commands: &mut Vec<Action>,
    palette: &Palette,
) {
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
        let result = model.result.as_ref();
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
                    controls::json_target(ui, model.target, local, commands);
                    if result.is_some_and(|snapshot| snapshot.json.is_some()) {
                        copy(ui, local, Key::ColorCopy, CopyKind::MiniJson, commands);
                    }
                });
                if let Some(value) = result.and_then(|snapshot| snapshot.json.as_deref()) {
                    ui.push_id("colors-developer-json", |ui| {
                        output(ui, value, local, palette)
                    });
                }
            }
            DeveloperOutput::Tree => {
                if let Some(snapshot) = result {
                    copy(ui, local, Key::ColorCopy, CopyKind::MiniTree, commands);
                    ScrollArea::vertical()
                        .id_salt("colors-component-tree")
                        .max_height(130.)
                        .show(ui, |ui| {
                            for row in &snapshot.analysis.tree {
                                ui.horizontal(|ui| {
                                    ui.add_space(
                                        (8. * f32::from(row.depth)).min(ui.available_width() * 0.4),
                                    );
                                    ui.add(
                                        egui::Label::new(RichText::new(&row.tag).monospace())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_keep_their_minimums_and_gap_at_supported_widths() {
        for width in [574., 680., 840., 870., 1180., 1600.] {
            let (source, preview) = column_widths(width).unwrap();
            assert!(source >= SOURCE_MIN_WIDTH);
            assert!(preview >= PREVIEW_MIN_WIDTH);
            assert!((source + COLUMN_GAP + preview - width).abs() < 0.001);
        }

        for width in [96., 180., 445., 573.9] {
            assert!(column_widths(width).is_none());
        }
    }

    #[test]
    fn scrolling_keeps_stacked_preview_visible_below_layout_hint() {
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 160.))),
                ..Default::default()
            },
            |ui| {
                ScrollArea::vertical()
                    .max_height(80.)
                    .vertical_scroll_offset(96.)
                    .show(ui, |ui| {
                        let clip = ui.clip_rect();
                        let mut commands = Vec::new();
                        workbench_columns(
                            ui,
                            &mut commands,
                            |source, _| {
                                source.allocate_space(vec2(1., 96.));
                            },
                            |preview, _| {
                                let (_, button) = preview
                                    .allocate_exact_size(vec2(100., 22.), egui::Sense::click());
                                assert!(button.rect.top() >= clip.top());
                                assert!(button.rect.bottom() <= clip.bottom());
                                assert_eq!(button.interact_rect, button.rect);
                                assert_eq!(preview.clip_rect().y_range(), clip.y_range());
                                preview.allocate_space(vec2(1., 140.));
                            },
                        );
                    });
            },
        );
    }
}
