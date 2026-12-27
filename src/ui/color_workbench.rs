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
        let geometry = WorkbenchGeometry::new(body, ui.spacing().interact_size.y);
        if geometry.body.is_positive() {
            let mut view = section(
                &mut ui,
                "colors-body",
                geometry.body,
                Layout::top_down(Align::Min),
            );
            view.spacing_mut().item_spacing = vec2(7., 6.);
            ScrollArea::vertical()
                .id_salt("colors-scroll")
                .auto_shrink([false, false])
                .show(&mut view, |ui| {
                    egui::Frame::new()
                        .inner_margin(geometry.padding)
                        .show(ui, |ui| {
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
                                ui.label(
                                    RichText::new(local.text(key))
                                        .color(color(self.palette.warning)),
                                );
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
                                        geometry.source_rows(),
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
        if geometry.footer.is_positive() {
            output_footer(
                &mut ui,
                geometry.footer,
                model,
                local,
                commands,
                self.palette,
            );
        }
    }
}

const SOURCE_MIN_WIDTH: f32 = 290.;
const PREVIEW_MIN_WIDTH: f32 = 270.;
const COLUMN_GAP: f32 = 14.;

struct WorkbenchGeometry {
    body: Rect,
    footer: Rect,
    padding: i8,
}

impl WorkbenchGeometry {
    fn new(rect: Rect, interaction_height: f32) -> Self {
        let footer_height = (interaction_height + 12.).min(rect.height());
        let boundary = rect.bottom() - footer_height;
        Self {
            body: rect.with_max_y(boundary),
            footer: rect.with_min_y(boundary),
            padding: if rect.width() >= 220. { 10 } else { 5 },
        }
    }

    fn source_rows(&self) -> usize {
        if self.body.height() >= 280. { 3 } else { 2 }
    }
}

fn column_widths(width: f32) -> Option<(f32, f32)> {
    let columns = width - COLUMN_GAP;
    if columns < SOURCE_MIN_WIDTH + PREVIEW_MIN_WIDTH {
        return None;
    }
    let source = (columns * 0.53).clamp(SOURCE_MIN_WIDTH, columns - PREVIEW_MIN_WIDTH);
    Some((source, columns - source))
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
    let mut source_ui = section(
        ui,
        "colors-source-column",
        source_rect,
        Layout::top_down(Align::Min),
    );
    source(&mut source_ui, commands);
    let source_bottom = source_ui.min_rect().bottom();
    let preview_origin = if alongside {
        egui::pos2(source_rect.right() + COLUMN_GAP, origin.y)
    } else {
        egui::pos2(origin.x, source_bottom + COLUMN_GAP)
    };
    let preview_rect = bounds(preview_origin.x, preview_origin.y, preview_width);
    let mut preview_ui = section(
        ui,
        "colors-preview-column",
        preview_rect,
        Layout::top_down(Align::Min),
    );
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
        controls::preview_profile(ui, model, local, commands);
    });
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

fn output_footer(
    ui: &mut Ui,
    rect: Rect,
    model: &Model,
    local: Localization,
    commands: &mut Vec<Action>,
    palette: &Palette,
) {
    ui.painter_at(rect)
        .rect_filled(rect, 0., color(palette.alternate));
    header_divider(ui, rect.with_max_y(rect.top() + 1.), palette);
    let inner = rect.shrink2(vec2(if rect.width() >= 220. { 10. } else { 5. }, 2.));
    if !inner.is_positive() {
        return;
    }
    let mut footer = section(
        ui,
        "colors-output-footer",
        inner,
        Layout::left_to_right(Align::Center),
    );
    let copy_label = local.text(Key::ColorCopy);
    let can_copy = !model.export_blocked
        && model
            .result
            .as_ref()
            .is_some_and(|result| result.output.is_some());
    let font = egui::TextStyle::Button.resolve(footer.style());
    let copy_width = footer.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(copy_label.into(), font, egui::Color32::WHITE)
            .size()
            .x
    }) + 2. * footer.spacing().button_padding.x
        + 2.;
    let copy_width = copy_width.min(inner.width() * 0.49);
    let format_width = (inner.width() - copy_width - footer.spacing().item_spacing.x).max(0.);
    if format_width > 0. {
        let format_rect = inner.with_max_x(inner.left() + format_width);
        let mut format = section(
            &mut footer,
            "colors-output-format",
            format_rect,
            Layout::left_to_right(Align::Center),
        );
        controls::format(&mut format, model, local, commands);
    }
    let copy_rect = inner.with_min_x(inner.right() - copy_width);
    let mut copy = section(
        &mut footer,
        "colors-output-copy",
        copy_rect,
        Layout::left_to_right(Align::Center),
    );
    let response = copy.add_enabled(can_copy, egui::Button::new(copy_label).truncate());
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
    fn copy_footer_does_not_consume_scrollable_body_bounds() {
        for height in [24., 120., 220., 520.] {
            let rect = Rect::from_min_size(egui::pos2(16., 40.), vec2(840., height));
            let layout = WorkbenchGeometry::new(rect, 24.);
            assert_eq!(layout.body.top(), rect.top());
            assert_eq!(layout.body.bottom(), layout.footer.top());
            assert_eq!(layout.footer.bottom(), rect.bottom());
            assert_eq!(layout.footer.height(), height.min(36.));
            assert_eq!(layout.source_rows(), if height >= 316. { 3 } else { 2 });
        }
    }
}
