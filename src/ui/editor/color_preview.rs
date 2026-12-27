//! Предпросмотр цветного значения по наведению. Исходный документ, выделение
//! и история изменений остаются обычными; подготовка выполняется worker.
use super::{BOLD_BRACE_FONT, viewport::VisualLine};
use crate::{presentation::EditorDocument, theme::ISLAND_DARK};
use eframe::egui::{
    self, Color32, Context, FontFamily, FontId, Id, Pos2, Rect, Response, Sense, TextureHandle, Ui,
    pos2, vec2,
};
use msstudio::{
    editor_engine::Revision, minecraft_fonts::render::PreviewFallback, text_colors::Span,
};
use msstudio_app::workspace::color_preview_value::{ValueKind, at};
use std::{ops::Range, sync::Arc};

mod runtime;
pub(in crate::ui) use runtime::Runtime;
const CONFIG: &str = "color-preview-config";
const HOVER: &str = "color-preview-hover";
const RESULT: &str = "color-preview-result";
const CUSTOM_FONT: &str = "msstudio-color-preview-custom";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PreviewMode {
    #[default]
    Ide,
    Minecraft,
    Custom,
}
#[derive(Clone, Copy, Default)]
struct FrameConfig {
    generation: u64,
    enabled: bool,
    mode: PreviewMode,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct HoverKey {
    generation: u64,
    owner: Id,
    revision: Option<Revision>,
    range: Range<usize>,
    kind: ValueKind,
    // Точный ограниченный исходный скаляр важен также для read-only reload,
    // где generation/revision могут остаться прежними.
    raw: Arc<str>,
}
#[derive(Clone)]
struct HoverRequest {
    key: HoverKey,
    frame: u64,
}
struct Styled {
    text: String,
    spans: Vec<Span>,
    truncated: bool,
}
struct BitmapView {
    texture: TextureHandle,
    width: u32,
    height: u32,
    fallbacks: Vec<PreviewFallback>,
    partial: bool,
    truncated: bool,
}
enum PreviewView {
    Empty,
    Text {
        styled: Styled,
        bitmap: Option<BitmapView>,
    },
}
#[derive(Clone)]
struct Ready {
    key: HoverKey,
    view: Arc<PreviewView>,
}

fn set_config(ctx: &Context, config: FrameConfig) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(CONFIG), config));
}
fn clear_hover(ctx: &Context) {
    ctx.data_mut(|d| {
        d.remove::<HoverRequest>(Id::unique(HOVER));
        d.remove::<Ready>(Id::unique(RESULT));
    });
}
fn stored_request(ctx: &Context) -> Option<HoverRequest> {
    ctx.data(|d| d.get_temp::<HoverRequest>(Id::unique(HOVER)))
}
fn current_request(ctx: &Context) -> Option<HoverRequest> {
    stored_request(ctx).filter(|request| request.frame == ctx.cumulative_frame_nr())
}
fn has_ready(ctx: &Context, key: &HoverKey) -> bool {
    ctx.data(|d| d.get_temp::<Ready>(Id::unique(RESULT)))
        .is_some_and(|ready| &ready.key == key)
}
fn publish(ctx: &Context, ready: Ready) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(RESULT), ready));
    ctx.request_repaint();
}

/// Ближайшая вставочная позиция галлеи не равна символу под курсором:
/// учитываем правую половину глифа, исключаем пустое место после текста.
fn glyph_at(visual: &VisualLine, doc: &EditorDocument, pos: Pos2, origin: Pos2) -> Option<usize> {
    if visual.is_mapped() {
        return None;
    }
    let source = &doc.document.text;
    let raw = visual.hit(pos, origin).0;
    if !source.is_char_boundary(raw) {
        return None;
    }
    let caret_x = origin.x + visual.local_x(raw)?;
    let byte = if pos.x < caret_x {
        source.get(..raw)?.char_indices().next_back()?.0
    } else {
        raw
    };
    let next = byte + source.get(byte..)?.chars().next()?.len_utf8();
    let left = origin.x + visual.local_x(byte)?;
    let right = origin.x + visual.local_x(next)?;
    (left <= pos.x && pos.x < right).then_some(byte)
}

pub(super) fn observe(
    ui: &Ui,
    doc: &EditorDocument,
    visual: &VisualLine,
    origin: Pos2,
    row: &Response,
) {
    let ctx = ui.ctx();
    let config = ctx
        .data(|d| d.get_temp::<FrameConfig>(Id::unique(CONFIG)))
        .unwrap_or_default();
    if !config.enabled
        || !ui.is_enabled()
        || doc.nbt_edit.is_some()
        || !row.hovered()
        || ui.input(|input| {
            input.pointer.any_down() || input.modifiers.ctrl || input.modifiers.command
        })
    {
        return;
    }
    let Some(pos) = row
        .hover_pos()
        .filter(|pos| row.rect.intersect(ui.clip_rect()).contains(*pos))
    else {
        return;
    };
    let Some(byte) = glyph_at(visual, doc, pos, origin) else {
        return;
    };
    let Some(candidate) = at(&doc.document, byte) else {
        return;
    };
    let Some(raw) = doc.document.text.get(candidate.range.clone()) else {
        return;
    };
    // Штатный tooltip сам ждёт остановку мыши. Не создаём работу для каждого
    // указателя во время прокрутки; готовим только реально раскрытую подсказку.
    let _ = row.clone().on_hover_ui(|ui| {
        let frame = ctx.cumulative_frame_nr();
        let ready = ctx.data_mut(|data| {
            let request = data.get_temp::<HoverRequest>(Id::unique(HOVER));
            // Сравниваем только один уже ограниченный скаляр; повторное
            // наведение не аллоцирует строку, изменённый текст — новый ключ.
            let raw_arc = request
                .as_ref()
                .filter(|old| old.key.raw.as_ref() == raw)
                .map_or_else(|| Arc::from(raw), |old| old.key.raw.clone());
            let key = HoverKey {
                generation: config.generation,
                owner: super::surface::widget_id(doc.epoch, doc.id, doc.generation),
                revision: doc.editor_buffer.as_ref().map(|b| b.revision),
                range: candidate.range.clone(),
                kind: candidate.kind,
                raw: raw_arc,
            };
            if let Some(mut old) = request.filter(|old| old.key == key) {
                old.frame = frame;
                data.insert_temp(Id::unique(HOVER), old);
            } else {
                data.insert_temp(
                    Id::unique(HOVER),
                    HoverRequest {
                        key: key.clone(),
                        frame,
                    },
                );
                data.remove::<Ready>(Id::unique(RESULT));
            }
            data.get_temp::<Ready>(Id::unique(RESULT))
                .filter(|ready| ready.key == key)
        });
        if let Some(ready) = ready {
            show(ui, &ready.view, config.mode);
        } else {
            ui.label("…");
        }
    });
}

fn show(ui: &mut Ui, view: &PreviewView, mode: PreviewMode) {
    let PreviewView::Text { styled, bitmap } = view else {
        return;
    };
    if let Some(bitmap) = bitmap {
        let size = vec2(bitmap.width as f32, bitmap.height as f32);
        let scale = (ui.ctx().content_rect().width() * 0.8 / size.x.max(1.)).min(1.);
        let (rect, _) = ui.allocate_exact_size(size * scale, Sense::hover());
        ui.painter().image(
            bitmap.texture.id(),
            rect,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
        for glyph in &bitmap.fallbacks {
            let p = pos2(
                rect.left() + glyph.x * scale,
                rect.top() + glyph.baseline * scale,
            );
            let clip = Rect::from_min_max(
                pos2(p.x, p.y - 18. * scale),
                pos2(p.x + (glyph.advance * scale).max(1.), p.y + 4. * scale),
            )
            .intersect(rect);
            let tint = Color32::from_rgb(glyph.rgb[0], glyph.rgb[1], glyph.rgb[2]);
            let font = if glyph.bold {
                FontId::new(14. * scale, FontFamily::Name(BOLD_BRACE_FONT.into()))
            } else {
                FontId::monospace(14. * scale)
            };
            let mut job = egui::text::LayoutJob::default();
            job.append(
                &glyph.character.to_string(),
                0.,
                egui::TextFormat {
                    font_id: font,
                    color: tint,
                    italics: glyph.italic,
                    ..Default::default()
                },
            );
            let painter = ui.painter().with_clip_rect(clip);
            let galley = painter.layout_job(job);
            painter.galley(p - vec2(0., galley.size().y), galley, tint);
        }
        // Неподдерживаемые символы не подменяем случайными глифами.
        if bitmap.partial && !bitmap.fallbacks.is_empty() {
            ui.weak(
                crate::localization::Localization::russian()
                    .text(crate::localization::Key::SettingsColorFontPartial),
            );
        }
    } else {
        let mut job =
            crate::ui::logs::text::job(&styled.text, &styled.spans, &[], None, &ISLAND_DARK);
        job.wrap.max_width = ui.ctx().content_rect().width().min(500.) * 0.8;
        if mode == PreviewMode::Custom {
            let family = FontFamily::Name(CUSTOM_FONT.into());
            // set_fonts применяется со следующего кадра, не обращаемся
            // к ещё не зарегистрированному семейству.
            if ui
                .ctx()
                .fonts(|fonts| fonts.definitions().families.contains_key(&family))
            {
                for section in &mut job.sections {
                    section.format.font_id.family = family.clone();
                }
            }
        }
        ui.label(job);
    }
    if styled.truncated || bitmap.as_ref().is_some_and(|image| image.truncated) {
        ui.weak(
            crate::localization::Localization::russian()
                .text(crate::localization::Key::SettingsColorPreviewTruncated),
        );
    }
}
