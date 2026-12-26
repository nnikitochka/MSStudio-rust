//! Типы NBT поверх обычного канонического JSON-редактора. Подсказки не
//! входят в текст, глифы редактора, буфер обмена, выделение или undo.
use std::ops::Range;

use eframe::egui::{
    Color32, CursorIcon, FontId, Id, Popup, Pos2, Rect, Response, ScrollArea, Sense, Ui, pos2, vec2,
};
use msstudio::{
    editor_engine::Revision,
    nbt::{NbtJsonAnalysis, NbtJsonHint, NbtTypeIssue},
};

use crate::{
    localization::{Key, Localization},
    presentation::{Action, EditorDocument},
    theme::{Palette, metrics},
};

use super::{color, surface::Surface, viewport::VisualLine};

// Запас для компактной метки типа и +N при нескольких значениях в строке.
// Размер не меняется от прокрутки, а текстовые координаты остаются прежними.
pub(super) const HINT_EXTENT: f32 = 190.;
const POPUP_STATE: &str = "nbt-type-popup";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner {
    widget: Id,
    revision: Revision,
    generation: u64,
}

fn owner(active: &EditorDocument) -> Option<Owner> {
    let edit = active.nbt_edit.as_ref()?;
    edit.analysis.as_ref()?;
    Some(Owner {
        widget: super::surface::widget_id(active.epoch, active.id, active.generation),
        revision: active.editor_buffer.as_ref()?.revision,
        generation: edit.generation,
    })
}

/// Не оставляем меню невидимой строки или старого снимка владельцем ввода.
pub(super) fn retain(ctx: &eframe::egui::Context, active: Option<&EditorDocument>) {
    let key = Id::unique(POPUP_STATE);
    if let Some((old, popup)) = ctx.data(|d| d.get_temp::<(Owner, Id)>(key))
        && (active.and_then(owner) != Some(old) || !Popup::is_id_open(ctx, popup))
    {
        Popup::close_id(ctx, popup);
        ctx.data_mut(|d| d.remove::<(Owner, Id)>(key));
    }
}

pub(super) fn finish(ctx: &eframe::egui::Context, drawn: Option<Id>) {
    let key = Id::unique(POPUP_STATE);
    if let Some((_, popup)) = ctx.data(|d| d.get_temp::<(Owner, Id)>(key))
        && drawn != Some(popup)
    {
        Popup::close_id(ctx, popup);
        ctx.data_mut(|d| d.remove::<(Owner, Id)>(key));
    }
}

fn hint_slice(hints: &[NbtJsonHint], range: Range<usize>) -> &[NbtJsonHint] {
    let start = hints.partition_point(|hint| hint.range.start < range.start);
    let end = hints.partition_point(|hint| hint.range.start < range.end);
    &hints[start..end]
}

fn issue<'a>(analysis: &'a NbtJsonAnalysis, hint: &NbtJsonHint) -> Option<&'a NbtTypeIssue> {
    // Не выводим тип из JSON-литерала: варианты принадлежат только анализу
    // домена, offset — начало этого значения в проверенной ревизии.
    let n = analysis
        .unresolved
        .binary_search_by_key(&hint.range.start, |i| i.range.start)
        .ok()?;
    analysis.unresolved.get(n)
}

struct Hints<'a> {
    slices: Vec<&'a [NbtJsonHint]>,
    count: usize,
}
impl<'a> Hints<'a> {
    fn row(analysis: &'a NbtJsonAnalysis, visual: &VisualLine) -> Self {
        let slices = if let Some(map) = visual.fold_map() {
            map.visible_value_starts()
                .map(|range| hint_slice(&analysis.hints, range))
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            vec![hint_slice(&analysis.hints, visual.range())]
        };
        let count = slices.iter().map(|s| s.len()).sum();
        Self { slices, count }
    }
    fn get(&self, mut index: usize) -> Option<&'a NbtJsonHint> {
        for slice in &self.slices {
            if index < slice.len() {
                return slice.get(index);
            }
            index -= slice.len();
        }
        None
    }
}

fn kind_label(hint: &NbtJsonHint, language: Localization) -> String {
    hint.ty.map_or_else(
        || language.text(Key::NbtUnknownType).to_owned(),
        |ty| ty.label(),
    )
}

fn value_preview(active: &EditorDocument, hint: &NbtJsonHint) -> String {
    let source = active
        .document
        .text
        .get(hint.range.clone())
        .unwrap_or_default();
    let mut chars = source.chars();
    let mut out = String::new();
    for _ in 0..32 {
        let Some(c) = chars.next() else { return out };
        if matches!(c, '\n' | '\r') {
            out.push('…');
            return out;
        }
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn choices(
    ui: &mut Ui,
    active: &EditorDocument,
    owner: Owner,
    issue: &NbtTypeIssue,
    language: Localization,
    popup: Id,
    actions: &mut Vec<Action>,
) {
    if issue.options.is_empty() {
        ui.weak(language.text(Key::NbtTypeIssue));
        return;
    }
    for (index, ty) in issue.options.iter().enumerate() {
        if ui.button(ty.label()).clicked()
            && let (Ok(at), Ok(index)) = (u32::try_from(issue.range.start), u16::try_from(index))
        {
            actions.push(Action::FocusEditor);
            actions.push(Action::ChooseNbtType(
                active.id,
                owner.generation,
                owner.revision,
                at,
                index,
            ));
            Popup::close_id(ui.ctx(), popup);
            ui.close();
            ui.ctx()
                .memory_mut(|memory| memory.request_focus(owner.widget));
        }
    }
}

fn chip(
    ui: &Ui,
    id: Id,
    text: String,
    at: Pos2,
    tint: Color32,
    clickable: bool,
    palette: &Palette,
) -> (Response, f32) {
    let galley =
        ui.painter()
            .layout_no_wrap(text, FontId::proportional(metrics::BODY_SIZE - 2.), tint);
    let rect = Rect::from_min_size(
        pos2(at.x, at.y - galley.size().y * 0.5 - 1.),
        galley.size() + vec2(8., 2.),
    );
    let response = ui.interact(
        rect,
        id,
        if clickable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    ui.painter().rect_filled(
        rect,
        3.,
        color(if clickable && response.hovered() {
            palette.row_hover
        } else {
            palette.alternate
        }),
    );
    ui.painter().galley(rect.min + vec2(4., 1.), galley, tint);
    (
        if clickable {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        },
        rect.right(),
    )
}

/// Значения в обычной форматированной строке показывают свой тип прямо
/// справа от текста. Для нескольких значений компактный список открывается
/// по +N, не сдвигая ни один исходный символ и не обходя скрытые поддеревья.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    ui: &Ui,
    active: &EditorDocument,
    visual: &VisualLine,
    row: Rect,
    origin: Pos2,
    surface: &mut Option<Surface<'_>>,
    palette: &Palette,
    language: Localization,
    actions: &mut Vec<Action>,
) -> Option<Id> {
    let edit = active.nbt_edit.as_ref()?;
    let analysis = edit.analysis.as_ref()?;
    let owner = owner(active)?;
    let hints = Hints::row(analysis, visual);
    let first = hints.get(0)?;
    let unknown = first.ty.is_none();
    let problem = unknown.then(|| issue(analysis, first)).flatten();
    let enabled = ui.is_enabled() && active.editable && !edit.saving;
    let label = kind_label(first, language);
    let id = owner.widget.with((
        "nbt-hint",
        owner.generation,
        owner.revision,
        first.range.start,
    ));
    let at = pos2(origin.x + visual.galley.size().x + 9., row.center().y);
    let clickable = enabled && problem.is_some_and(|p| !p.options.is_empty());
    let tint = color(if unknown {
        palette.warning
    } else {
        palette.muted
    });
    let (first_chip, right) = chip(ui, id, label, at, tint, clickable, palette);
    let first_chip = first_chip.on_hover_text(if unknown {
        language
            .text(if clickable {
                Key::NbtChooseType
            } else {
                Key::NbtTypeIssue
            })
            .to_owned()
    } else {
        value_preview(active, first)
    });
    let mut drawn = None;
    if let Some(p) = problem.filter(|_| clickable) {
        if first_chip.clicked() {
            actions.push(Action::FocusEditor);
        }
        if let Some(s) = surface {
            s.fold_control(&first_chip);
        }
        let popup = Popup::default_response_id(&first_chip);
        if Popup::menu(&first_chip)
            .show(|ui| choices(ui, active, owner, p, language, popup, actions))
            .is_some()
        {
            drawn = Some(popup);
        }
    }
    if hints.count > 1 {
        // В списке не материализуются строки всех compact JSON-значений.
        let (more, _) = chip(
            ui,
            id.with("more"),
            format!("+{}", hints.count - 1),
            pos2(right + 4., at.y),
            color(palette.muted),
            enabled,
            palette,
        );
        let more = more.on_hover_text(language.text(Key::NbtMoreTypes));
        if enabled {
            if more.clicked() {
                actions.push(Action::FocusEditor);
            }
            if let Some(s) = surface {
                s.fold_control(&more);
            }
            let popup = Popup::default_response_id(&more);
            if Popup::menu(&more)
                .width(260.)
                .show(|ui| {
                    ScrollArea::vertical().max_height(280.).show_rows(
                        ui,
                        24.,
                        hints.count,
                        |ui, rows| {
                            for n in rows {
                                let Some(hint) = hints.get(n) else { continue };
                                ui.horizontal(|ui| {
                                    let label = kind_label(hint, language);
                                    if let Some(p) =
                                        issue(analysis, hint).filter(|p| !p.options.is_empty())
                                    {
                                        ui.menu_button(label, |ui| {
                                            choices(ui, active, owner, p, language, popup, actions)
                                        });
                                    } else {
                                        ui.weak(label);
                                    }
                                    ui.label(value_preview(active, hint));
                                });
                            }
                        },
                    );
                })
                .is_some()
            {
                drawn = Some(popup);
            }
        }
    }
    if let Some(popup) = drawn {
        ui.ctx()
            .data_mut(|d| d.insert_temp(Id::unique(POPUP_STATE), (owner, popup)));
    }
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_menu_is_owned_by_current_json_revision() {
        use crate::{
            presentation::EditorNbtEdit,
            ui::{Studio, editor::test_fixture},
        };
        use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput};
        use msstudio::nbt::{NbtType, TagKind};
        use std::sync::Arc;

        let ctx = Context::default();
        let source = "{\n  \"key\": 1\n}";
        let (_, mut active) = test_fixture::editor(source, "sample.json", true);
        let at = source.find('1').unwrap();
        active.nbt_edit = Some(EditorNbtEdit {
            generation: 7,
            analysis: Some(Arc::new(NbtJsonAnalysis {
                revision: [0; 32],
                hints: vec![NbtJsonHint {
                    range: at..at + 1,
                    ty: None,
                    origin: None,
                }],
                unresolved: vec![NbtTypeIssue {
                    range: at..at + 1,
                    options: vec![
                        NbtType {
                            kind: TagKind::Byte,
                            list_element: None,
                        },
                        NbtType {
                            kind: TagKind::Int,
                            list_element: None,
                        },
                    ],
                }],
                limited: false,
            })),
            saving: false,
            notice: None,
        });
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(640., 400.));
        let frame = |events: Vec<Event>, editor_active| {
            let mut actions = Vec::new();
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    retain(ui.ctx(), Some(&active));
                    let _ =
                        studio.virtual_document(ui, screen, &active, editor_active, &mut actions);
                },
            );
            let text_center = |label: &str| {
                output.shapes.iter().find_map(|shape| match &shape.shape {
                    eframe::egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
            };
            let target = text_center(Localization::russian().text(Key::NbtUnknownType));
            let choice = text_center("Byte");
            let popup = ctx
                .data(|d| d.get_temp::<(Owner, Id)>(Id::unique(POPUP_STATE)))
                .map(|(_, popup)| popup);
            output.drop_without_applying_deltas();
            (target, popup, actions, choice)
        };
        let click = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let (target, _, _, _) = frame(vec![], false);
        let target = target.expect("метка типа рисуется и у неактивного редактора");
        frame(vec![Event::PointerMoved(target)], false);
        frame(vec![click(target, true)], false);
        let (_, popup, actions, _) = frame(vec![click(target, false)], false);
        assert!(actions.contains(&Action::FocusEditor));
        let popup = popup.expect("реальное нажатие открыло меню типов");
        assert!(Popup::is_id_open(&ctx, popup));
        let (_, _, _, choice) = frame(vec![], true);
        let choice = choice.expect("реальная метка варианта Byte");
        frame(vec![Event::PointerMoved(choice)], true);
        frame(vec![click(choice, true)], true);
        let (_, _, actions, _) = frame(vec![click(choice, false)], true);
        assert!(actions.contains(&Action::ChooseNbtType(
            active.id,
            7,
            active.editor_buffer.as_ref().unwrap().revision,
            at as u32,
            0
        )));
        assert!(!Popup::is_id_open(&ctx, popup));
        frame(vec![Event::PointerMoved(target)], true);
        frame(vec![click(target, true)], true);
        frame(vec![click(target, false)], true);
        assert!(Popup::is_id_open(&ctx, popup));
        // Вкладка/ревизия могла смениться без следующего render строки.
        retain(&ctx, None);
        assert!(!Popup::is_id_open(&ctx, popup));
        assert_eq!(&*active.document.text, source);
    }

    #[test]
    fn value_start_ranges_do_not_attach_hidden_or_previous_values() {
        let hints = [0, 3, 10, 21, 42].map(|start| NbtJsonHint {
            range: start..start + 2,
            ty: None,
            origin: None,
        });
        assert_eq!(hint_slice(&hints, 3..10).len(), 1);
        assert_eq!(hint_slice(&hints, 4..21)[0].range.start, 10);
        assert_eq!(hint_slice(&hints, 20..21).len(), 0);
        assert_eq!(hint_slice(&hints, 21..43).len(), 2);
    }
}
