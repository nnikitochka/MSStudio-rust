//! Проекции разобранного текста на игровые сцены. Никаких действий над исходником.

use std::ops::Range;

use eframe::egui::{
    self, Align, Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, pos2,
    text::{Galley, LayoutJob, TextFormat},
    vec2,
};
use msstudio_app::color_workbench::{
    Analysis, Backdrop, Decoration, GradientText, Mode, Model, Scene,
};
use msstudio_editor::{
    color_workbench::ColorRun,
    text_colors::{Color, Style},
};

use super::font_preview::FontPreviewImage;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    localization::{Key, Localization},
    theme::metrics,
    ui::editor::BOLD_BRACE_FONT,
};

const INSET: f32 = 12.;
const PREVIEW_SIZE: f32 = metrics::BODY_SIZE;
const LINE_HEIGHT: f32 = 18.;
const MAX_SCALARS: usize = 512;
const MAX_BYTES: usize = 4096;
const MAX_ROWS: usize = 24;
const GAME_TEXT: Color32 = Color32::from_rgb(240, 240, 240);

#[derive(Clone, Copy)]
enum Preview<'a> {
    Gradient(&'a GradientText),
    Mini(&'a Analysis),
}

impl<'a> Preview<'a> {
    fn text(self) -> &'a str {
        match self {
            Self::Gradient(result) => &result.text,
            Self::Mini(result) => &result.text,
        }
    }

    fn has_obfuscation(self) -> bool {
        match self {
            Self::Gradient(result) => result
                .runs
                .iter()
                .take_while(|run| run.range.start < MAX_BYTES)
                .any(|run| run.decorations.contains(Decoration::Obfuscated)),
            Self::Mini(result) => result
                .runs
                .iter()
                .take_while(|run| run.range.start < MAX_BYTES)
                .any(|run| run.style.obfuscated),
        }
    }
}

#[derive(Clone, Copy)]
struct SceneLayout {
    align: Align,
    rows: usize,
    height: f32,
    above: f32,
    below: f32,
    icon: f32,
}

impl SceneLayout {
    fn new(scene: Scene, wide: bool) -> Self {
        let (align, rows, height, above, below, icon) = match scene {
            Scene::Plain => (Align::LEFT, MAX_ROWS, 64., 0., 0., 0.),
            Scene::ChatOpen => (Align::LEFT, MAX_ROWS, 142., 0., 26., 0.),
            Scene::ChatClosed => (Align::LEFT, 10, 112., 0., 0., 0.),
            Scene::Hologram => (Align::Center, MAX_ROWS, 126., 0., 0., 0.),
            Scene::ServerList => (Align::LEFT, 2, 80., 17., 0., 42.),
            Scene::TabHeader => (Align::Center, MAX_ROWS, 104., 0., 50., 0.),
            Scene::TabFooter => (Align::Center, MAX_ROWS, 104., 50., 0., 0.),
            Scene::TabPlayer => (Align::LEFT, 1, 82., 19., 19., 23.),
            Scene::ChestTitle => (Align::LEFT, 1, 94., 0., 60., 0.),
            Scene::ItemName => (Align::LEFT, 1, 49., 0., 0., 0.),
            Scene::Lore => (Align::LEFT, MAX_ROWS, 67., 18., 0., 0.),
        };
        Self {
            align,
            rows,
            height,
            above,
            below,
            icon: if wide { icon } else { 0. },
        }
    }

    fn place(self, frame: Rect, galley: &Galley, scene: Scene) -> Pos2 {
        let left = frame.left() + INSET + self.icon;
        let width = (frame.right() - INSET - left).max(0.);
        let x = if self.align == Align::Center {
            left + width * 0.5
        } else {
            left
        };
        let top = frame.top() + INSET + self.above;
        let bottom = frame.bottom() - INSET - self.below;
        let height = galley.size().y;
        let y = match scene {
            Scene::ChatOpen | Scene::ChatClosed => bottom - height,
            Scene::Hologram | Scene::ItemName | Scene::TabPlayer => (top + bottom - height) * 0.5,
            _ => top,
        };
        pos2(x, y.max(top))
    }
}

pub(super) fn draw(
    ui: &mut Ui,
    model: &Model,
    strings: &Localization,
    preview: Option<&FontPreviewImage>,
) {
    if model.mode == Mode::Gradient
        && model.scene == Scene::Plain
        && let Some(preview) = preview
    {
        draw_minecraft(ui, preview, strings);
        return;
    }
    let source = match model.mode {
        Mode::Gradient => model
            .gradient_result
            .as_deref()
            .map(|result| Preview::Gradient(&result.styled)),
        Mode::MiniMessage => model
            .mini_result
            .as_deref()
            .map(|result| Preview::Mini(&result.analysis)),
    };
    let width = ui.available_width();
    if !width.is_finite() || width <= 0. {
        return;
    }
    let scene = model.scene;
    let layout = SceneLayout::new(scene, width >= 148.);
    let (visible, truncated) = bounded_text(source.map_or("", Preview::text));
    let fallback = match scene {
        Scene::ChestTitle => Color32::from_gray(63),
        Scene::Lore => Color32::from_gray(170),
        Scene::Plain => ui.visuals().text_color(),
        _ => GAME_TEXT,
    };
    let mut job = LayoutJob {
        halign: layout.align,
        ..Default::default()
    };
    job.wrap.max_width = (width - 2. * INSET - layout.icon).max(1.);
    job.wrap.max_rows = layout.rows;
    if visible.is_empty() {
        let mut empty = default_format(ui.visuals().weak_text_color());
        if scene == Scene::ChestTitle {
            empty.color = fallback;
        }
        job.append(strings.text(Key::ColorPreviewEmpty), 0., empty);
    } else if let Some(source) = source {
        append_preview(&mut job, source, visible, fallback);
    }
    let galley = ui.painter().layout_job(job);
    let height = (galley.size().y + 2. * INSET + layout.above + layout.below).max(layout.height);
    let chat =
        model.mode == Mode::MiniMessage && matches!(scene, Scene::ChatOpen | Scene::ChatClosed);
    let sense = if chat { Sense::click() } else { Sense::hover() };
    let (frame, response) = ui.allocate_exact_size(vec2(width, height), sense);
    let origin = layout.place(frame, &galley, scene);
    let painter = ui.painter().with_clip_rect(frame.intersect(ui.clip_rect()));
    let visuals = ui.visuals();
    let chrome = Chrome {
        surface: visuals.extreme_bg_color,
        outline: visuals.widgets.noninteractive.bg_stroke.color,
    };
    let clipped = truncated || galley.elided;
    paint_frame(&painter, frame, scene, model.backdrop, chrome, strings);
    paint_underlay(&painter, frame, scene, layout, &galley, origin);
    let selected_event = if chat && let Some(Preview::Mini(analysis)) = source {
        chat_event(
            ui,
            response,
            ChatHit {
                galley: &galley,
                origin,
                visible,
                analysis,
                revision: model.revision,
            },
            strings,
        )
    } else {
        None
    };
    painter.galley(origin, galley, fallback);
    ui.horizontal_wrapped(|ui| {
        ui.weak(strings.text(Key::ColorPreviewMono));
        if clipped {
            ui.label(strings.text(Key::ColorPreviewClipped));
        }
        if selected_event.is_some() {
            ui.weak(strings.text(Key::ColorPreviewInert));
        }
        if source.is_some_and(Preview::has_obfuscation) {
            ui.weak(strings.text(Key::ColorPreviewObfuscated));
        }
    });
    if let Some((action, value)) = selected_event {
        ui.horizontal_wrapped(|ui| {
            ui.label(strings.text(Key::ColorPreviewClick));
            ui.label(action);
            ui.label(egui::RichText::new(value).monospace());
        });
    }
}

fn draw_minecraft(ui: &mut Ui, preview: &FontPreviewImage, strings: &Localization) {
    let visuals = ui.visuals();
    let width = ui.available_width();
    if !width.is_finite() || width <= 2. * INSET + 2. {
        return;
    }
    egui::Frame::new()
        .fill(visuals.extreme_bg_color)
        .stroke(Stroke::new(
            1.,
            visuals.widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(4.)
        .inner_margin(INSET)
        .show(ui, |ui| {
            // Не сжимаем глифы до нечитаемого размера в узкой колонке.
            // Прокрутка показывает остаток растра, не затрагивая исходник.
            ui.set_min_width((width - 2. * INSET - 2.).max(1.));
            ui.set_min_height(64. - 2. * INSET);
            let size = preview.texture.resolution_vec2();
            egui::ScrollArea::horizontal()
                .id_salt("minecraft-color-preview")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(egui::Image::new((preview.texture.id(), size)));
                });
        });
    ui.horizontal_wrapped(|ui| {
        ui.weak(strings.text(Key::ColorPreviewMinecraft));
        if preview.truncated {
            ui.label(strings.text(Key::ColorPreviewClipped));
        }
    });
}

pub(super) fn bounded_text(text: &str) -> (&str, bool) {
    let mut remaining = MAX_SCALARS;
    for (start, cluster) in text.grapheme_indices(true) {
        let length = cluster.chars().take(remaining + 1).count();
        if start + cluster.len() > MAX_BYTES || length > remaining {
            return (&text[..start], true);
        }
        remaining -= length;
    }
    (text, false)
}

fn default_format(foreground: Color32) -> TextFormat {
    TextFormat {
        font_id: FontId::monospace(PREVIEW_SIZE),
        color: foreground,
        line_height: Some(LINE_HEIGHT),
        ..Default::default()
    }
}

fn literal_color(value: Option<Color>, fallback: Color32) -> Color32 {
    if let Some(Color::Rgb([r, g, b])) = value {
        Color32::from_rgb(r, g, b)
    } else {
        fallback
    }
}

fn format_style(style: Style, fallback: Color32) -> TextFormat {
    let mut foreground = literal_color(style.foreground, fallback);
    let mut background = literal_color(style.background, Color32::TRANSPARENT);
    if style.inverse {
        std::mem::swap(&mut foreground, &mut background);
    }
    let mut format = default_format(foreground);
    if style.bold {
        format.font_id.family = FontFamily::Name(BOLD_BRACE_FONT.into());
    }
    format.background = background;
    format.italics = style.italic;
    if style.underline {
        format.underline = Stroke::new(1., foreground);
    }
    if style.strikethrough {
        format.strikethrough = Stroke::new(1., foreground);
    }
    format
}

pub(super) fn gradient_style(run: &ColorRun) -> Style {
    Style {
        foreground: run.rgb.map(Color::Rgb),
        bold: run.decorations.contains(Decoration::Bold),
        italic: run.decorations.contains(Decoration::Italic),
        underline: run.decorations.contains(Decoration::Underline),
        strikethrough: run.decorations.contains(Decoration::Strike),
        obfuscated: run.decorations.contains(Decoration::Obfuscated),
        ..Style::default()
    }
}

fn append_preview(job: &mut LayoutJob, source: Preview<'_>, visible: &str, fallback: Color32) {
    let default = Style::default();
    let mut position = 0;
    let mut append = |range: Range<usize>, style: Style| {
        let end = range.end.min(visible.len());
        let start = range.start.max(position).min(end);
        if let Some(gap) = visible.get(position..start).filter(|text| !text.is_empty()) {
            job.append(gap, 0., format_style(default, fallback));
        }
        if let Some(segment) = visible.get(start..end).filter(|text| !text.is_empty()) {
            append_run(
                job,
                segment,
                format_style(style, fallback),
                style.obfuscated,
                start,
            );
        }
        position = end;
        position < visible.len()
    };
    match source {
        Preview::Gradient(result) => {
            for run in &result.runs {
                let style = gradient_style(run);
                if !append(run.range.clone(), style) {
                    break;
                }
            }
        }
        Preview::Mini(result) => {
            for run in &result.runs {
                if !append(run.range.clone(), run.style) {
                    break;
                }
            }
        }
    }
    if position < visible.len() {
        job.append(&visible[position..], 0., format_style(default, fallback));
    }
}

fn append_run(
    job: &mut LayoutJob,
    segment: &str,
    format: TextFormat,
    obfuscated: bool,
    position: usize,
) {
    if !obfuscated {
        job.append(segment, 0., format);
        return;
    }
    // Статическая маска сохраняет число скаляров и переводы строк:
    // подсказка события продолжает ссылаться на исходный диапазон.
    const MASK: [char; 8] = ['A', 'K', 'M', 'R', 'W', 'X', '7', '9'];
    let masked: String = segment
        .chars()
        .enumerate()
        .map(|(index, ch)| {
            if ch.is_whitespace() {
                ch
            } else {
                MASK[(position + index + ch as usize) % MASK.len()]
            }
        })
        .collect();
    job.append(&masked, 0., format);
}

#[derive(Clone, Copy)]
struct Chrome {
    surface: Color32,
    outline: Color32,
}

fn paint_frame(
    painter: &Painter,
    frame: Rect,
    scene: Scene,
    backdrop: Backdrop,
    chrome: Chrome,
    strings: &Localization,
) {
    match scene {
        Scene::Plain => {
            painter.rect_filled(frame, 4., chrome.surface);
            painter.rect_stroke(
                frame,
                4.,
                Stroke::new(1., chrome.outline),
                StrokeKind::Inside,
            );
        }
        Scene::ChatOpen
        | Scene::ChatClosed
        | Scene::Hologram
        | Scene::TabHeader
        | Scene::TabFooter
        | Scene::TabPlayer => {
            paint_backdrop(painter, frame, backdrop);
        }
        Scene::ServerList => {
            painter.rect_filled(frame, 3., Color32::from_rgb(35, 34, 33));
            painter.rect_stroke(
                frame,
                3.,
                Stroke::new(1., Color32::from_gray(89)),
                StrokeKind::Inside,
            );
            let icon_width = if frame.width() >= 148. { 42. } else { 0. };
            if icon_width > 0. {
                paint_block(
                    painter,
                    frame.left_top() + vec2(INSET, INSET),
                    32.,
                    backdrop,
                );
            }
            painter.text(
                frame.left_top() + vec2(INSET + icon_width, INSET),
                Align2::LEFT_TOP,
                strings.text(Key::ColorPreviewServer),
                FontId::monospace(PREVIEW_SIZE),
                GAME_TEXT,
            );
        }
        Scene::ChestTitle => {
            painter.rect_filled(frame, 3., Color32::from_gray(199));
            painter.rect_stroke(
                frame,
                3.,
                Stroke::new(2., Color32::from_gray(78)),
                StrokeKind::Inside,
            );
            paint_inventory(painter, frame);
        }
        Scene::ItemName | Scene::Lore => {
            painter.rect_filled(frame, 3., Color32::from_rgb(19, 10, 26));
            painter.rect_stroke(
                frame,
                3.,
                Stroke::new(1., Color32::from_rgb(82, 45, 114)),
                StrokeKind::Inside,
            );
            if scene == Scene::Lore {
                painter.text(
                    frame.left_top() + vec2(INSET, INSET),
                    Align2::LEFT_TOP,
                    strings.text(Key::ColorPreviewItemTitle),
                    FontId::monospace(PREVIEW_SIZE),
                    GAME_TEXT,
                );
            }
        }
    }
}

fn paint_underlay(
    painter: &Painter,
    frame: Rect,
    scene: Scene,
    layout: SceneLayout,
    galley: &Galley,
    origin: Pos2,
) {
    let translucent = Color32::from_black_alpha(155);
    match scene {
        Scene::ChatOpen | Scene::ChatClosed => {
            for row in &galley.rows {
                painter.rect_filled(
                    row.rect().translate(origin.to_vec2()).expand2(vec2(4., 0.)),
                    0.,
                    translucent,
                );
            }
            if scene == Scene::ChatOpen {
                let bounds = Rect::from_min_max(
                    pos2(frame.left() + 6., frame.bottom() - 24.),
                    frame.right_bottom() - vec2(6., 6.),
                );
                painter.rect_filled(bounds, 0., Color32::from_black_alpha(190));
                painter.text(
                    bounds.left_center() + vec2(4., 0.),
                    Align2::LEFT_CENTER,
                    ">",
                    FontId::monospace(PREVIEW_SIZE),
                    GAME_TEXT,
                );
            }
        }
        Scene::Hologram => {
            let bounds = galley
                .rect
                .translate(origin.to_vec2())
                .expand2(vec2(5., 2.));
            painter.rect_filled(bounds, 2., Color32::from_black_alpha(120));
        }
        Scene::TabHeader | Scene::TabFooter | Scene::TabPlayer => {
            let panel = frame.shrink2(vec2(6., 4.));
            painter.rect_filled(panel, 0., Color32::from_black_alpha(176));
            match scene {
                Scene::TabHeader => paint_tab_grid(painter, panel, panel.bottom() - 39.),
                Scene::TabFooter => paint_tab_grid(painter, panel, panel.top() + 9.),
                Scene::TabPlayer if layout.icon > 0. => paint_tab_avatar(painter, origin),
                _ => {}
            }
        }
        _ => {}
    }
}

fn scene_colors(backdrop: Backdrop) -> [Color32; 4] {
    let palette = match backdrop {
        Backdrop::Grass => [[94, 139, 165], [93, 125, 70], [76, 100, 54], [81, 64, 43]],
        Backdrop::Desert => [
            [116, 150, 166],
            [177, 152, 99],
            [153, 126, 77],
            [137, 108, 65],
        ],
        Backdrop::Stone => [[106, 125, 143], [112, 115, 116], [78, 84, 88], [69, 73, 78]],
        Backdrop::Water => [
            [101, 146, 174],
            [62, 110, 150],
            [47, 92, 136],
            [41, 79, 119],
        ],
    };
    palette.map(|[r, g, b]| Color32::from_rgb(r, g, b))
}

fn paint_backdrop(painter: &Painter, frame: Rect, backdrop: Backdrop) {
    let [sky, surface, shade, depth] = scene_colors(backdrop);
    painter.rect_filled(frame, 0., sky);
    // Сцена условная: ограниченное число нативных примитивов вместо изображения карты.
    let step = frame.width() / 16.;
    for (index, rise) in [
        0., 0., 0.08, 0.08, 0.16, 0.16, 0.12, 0.12, 0.04, 0., 0., 0.06, 0.06, 0.12, 0.12, 0.,
    ]
    .into_iter()
    .enumerate()
    {
        let left = frame.left() + index as f32 * step;
        let right = left + step;
        let top = frame.top() + frame.height() * (0.66 - rise);
        painter.rect_filled(
            Rect::from_min_max(pos2(left, top), pos2(right, frame.bottom())),
            0.,
            if index % 3 == 1 { shade } else { surface },
        );
        let lower = (top + frame.height() * 0.18).min(frame.bottom());
        painter.rect_filled(
            Rect::from_min_max(pos2(left, lower), pos2(right, frame.bottom())),
            0.,
            if index % 2 == 0 { shade } else { depth },
        );
    }
    painter.rect_filled(frame, 0., Color32::from_black_alpha(66));
}

fn paint_block(painter: &Painter, origin: Pos2, size: f32, backdrop: Backdrop) {
    let [sky, surface, shade, depth] = scene_colors(backdrop);
    painter.rect_filled(Rect::from_min_size(origin, vec2(size, size)), 1., depth);
    let tile = size / 4.;
    for row in 0..4 {
        for column in 0..4 {
            let color = match (row, column) {
                (0, 0 | 2) => sky,
                (0 | 1, 0..=3) => surface,
                (2 | 3, 0 | 2) => shade,
                _ => depth,
            };
            painter.rect_filled(
                Rect::from_min_size(
                    origin + vec2(column as f32 * tile, row as f32 * tile),
                    vec2(tile, tile),
                ),
                0.,
                color,
            );
        }
    }
}

fn paint_inventory(painter: &Painter, frame: Rect) {
    let size = ((frame.width() - 2. * INSET) / 9.).min(19.);
    if size < 4. {
        return;
    }
    let origin = pos2(frame.left() + INSET, frame.bottom() - 10. - size * 3.);
    for row in 0..3 {
        for column in 0..9 {
            let slot = Rect::from_min_size(
                origin + vec2(column as f32 * size, row as f32 * size),
                vec2(size - 1., size - 1.),
            );
            painter.rect_filled(slot, 0., Color32::from_gray(135));
            painter.line_segment(
                [slot.left_bottom(), slot.left_top()],
                Stroke::new(1., Color32::from_gray(80)),
            );
            painter.line_segment(
                [slot.left_top(), slot.right_top()],
                Stroke::new(1., Color32::from_gray(80)),
            );
            painter.line_segment(
                [slot.left_bottom(), slot.right_bottom()],
                Stroke::new(1., Color32::from_gray(227)),
            );
        }
    }
}

fn paint_tab_grid(painter: &Painter, panel: Rect, top: f32) {
    let width = ((panel.width() - 20.) / 3.).max(0.);
    if width < 4. {
        return;
    }
    for row in 0..2 {
        for column in 0..3 {
            let rect = Rect::from_min_size(
                pos2(
                    panel.left() + 8. + column as f32 * (width + 2.),
                    top + row as f32 * 15.,
                ),
                vec2(width, 12.),
            );
            painter.rect_filled(rect, 0., Color32::from_white_alpha(21));
        }
    }
}

fn paint_tab_avatar(painter: &Painter, origin: Pos2) {
    let rect = Rect::from_min_size(origin + vec2(-19., 2.), vec2(14., 14.));
    painter.rect_filled(rect, 0., Color32::from_rgb(157, 111, 73));
    painter.rect_filled(
        rect.with_max_y(rect.top() + 4.),
        0.,
        Color32::from_rgb(77, 52, 33),
    );
    for x in [2., 9.] {
        painter.rect_filled(
            Rect::from_min_size(rect.left_top() + vec2(x, 6.), vec2(3., 2.)),
            0.,
            Color32::from_rgb(69, 87, 139),
        );
    }
}

struct ChatHit<'a> {
    galley: &'a Galley,
    origin: Pos2,
    visible: &'a str,
    analysis: &'a Analysis,
    revision: u64,
}

fn chat_event(
    ui: &Ui,
    response: Response,
    hit: ChatHit<'_>,
    strings: &Localization,
) -> Option<(String, String)> {
    let ChatHit {
        galley,
        origin,
        visible,
        analysis,
        revision,
    } = hit;
    let click = response.clicked();
    let pointer = response
        .hover_pos()
        .or_else(|| response.interact_pointer_pos());
    let events = pointer.and_then(|pointer| {
        let index = text_byte_at(galley, pointer - origin, visible)?;
        let run = analysis.runs.partition_point(|run| run.range.end <= index);
        analysis
            .runs
            .get(run)
            .filter(|run| run.range.contains(&index))
            .map(|run| &run.events)
    });
    let id = ui.make_persistent_id("colors-chat-inspection");
    if click {
        let selected = events.and_then(|events| {
            if let Some(value) = &events.click {
                Some((
                    revision,
                    value.action().to_owned(),
                    value.value().to_owned(),
                ))
            } else {
                events.insertion.as_ref().map(|value| {
                    (
                        revision,
                        strings.text(Key::ColorPreviewInsertion).to_owned(),
                        value.to_string(),
                    )
                })
            }
        });
        ui.data_mut(|data| {
            if let Some(selected) = selected {
                data.insert_temp(id, selected);
            } else {
                data.remove::<(u64, String, String)>(id);
            }
        });
    }
    if let Some(hover) = events.and_then(|events| events.hover.as_deref())
        && hover.action() == "show_text"
    {
        response.on_hover_ui_at_pointer(|ui| {
            ui.set_max_width(320.);
            ui.label(strings.text(Key::ColorPreviewHover));
            ui.monospace(hover.preview());
            ui.weak(strings.text(Key::ColorPreviewInert));
        });
    }
    ui.data_mut(|data| data.get_temp::<(u64, String, String)>(id))
        .filter(|(source_revision, _, _)| *source_revision == revision)
        .map(|(_, action, value)| (action, value))
}

fn text_byte_at(galley: &Galley, offset: egui::Vec2, source: &str) -> Option<usize> {
    let pos = pos2(offset.x, offset.y);
    let mut character = 0;
    for (row_index, row) in galley.rows.iter().enumerate() {
        if row.rect().contains(pos) {
            let x = pos.x - row.pos.x;
            let (index, _) = row
                .glyphs
                .iter()
                .enumerate()
                .find(|(_, glyph)| glyph.pos.x <= x && x < glyph.max_x())?;
            if galley.elided && row_index + 1 == galley.rows.len() && index + 1 == row.glyphs.len()
            {
                return None;
            }
            return source
                .char_indices()
                .nth(character + index)
                .map(|(byte, _)| byte);
        }
        character += row.glyphs.len() + usize::from(row.ends_with_newline);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_limit_never_cuts_a_grapheme_and_does_not_change_source() {
        let text = format!("{}я\u{301} end", "a".repeat(MAX_SCALARS - 1));
        let (clipped, truncated) = bounded_text(&text);
        assert!(truncated);
        assert_eq!(clipped.len(), MAX_SCALARS - 1);
        assert!(text.contains("я\u{301} end"));
        assert_eq!(bounded_text("🌍 номер"), ("🌍 номер", false));
    }

    #[test]
    fn actual_layout_cuts_motd_and_closed_chat_but_keeps_open_chat() {
        use crate::ui::test_support::HeadlessContextExt;

        egui::Context::default()
            .run_headless_ui(egui::RawInput::default(), |ui| {
                for (scene, rows, elided) in [
                    (Scene::ServerList, 2, true),
                    (Scene::ChatClosed, 10, true),
                    (Scene::ChatOpen, 12, false),
                ] {
                    let mut job = LayoutJob::default();
                    job.wrap.max_rows = SceneLayout::new(scene, true).rows;
                    job.append(
                        "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12",
                        0.,
                        default_format(GAME_TEXT),
                    );
                    let galley = ui.painter().layout_job(job);
                    assert_eq!((galley.rows.len(), galley.elided), (rows, elided));
                }
            })
            .drop_without_applying_deltas();
    }

    #[test]
    fn hover_resolves_utf8_byte_after_newline_and_ignores_empty_space() {
        use crate::ui::test_support::HeadlessContextExt;

        egui::Context::default()
            .run_headless_ui(egui::RawInput::default(), |ui| {
                let text = "Я\nДЖ";
                let mut job = LayoutJob::default();
                job.append(text, 0., default_format(GAME_TEXT));
                let galley = ui.painter().layout_job(job);
                let row = &galley.rows[1];
                let glyph = &row.glyphs[1];
                let x = row.pos.x + (glyph.pos.x + glyph.max_x()) / 2.;
                let y = row.rect().center().y;
                assert_eq!(text_byte_at(&galley, vec2(x, y), text), text.find('Ж'));
                assert_eq!(
                    text_byte_at(&galley, vec2(row.rect().right() + 1., y), text),
                    None
                );
            })
            .drop_without_applying_deltas();
    }
}
