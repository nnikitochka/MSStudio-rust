use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Layout, Painter, Pos2, Rect, Response, Role, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, vec2,
};

use crate::{
    localization::Localization,
    presentation::{Action, Control, WindowAction},
    theme::{Palette, metrics},
};

use super::icons::{Icon, glyph};

pub(super) fn color(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// Информационная подсказка привязана к позиции, не принимает ввод
/// и не отбирает у редактора фокус. Время её жизни определяет владелец.
pub(in crate::ui) fn editor_hint(
    ctx: &egui::Context,
    id: egui::Id,
    anchor: Pos2,
    message: &str,
    palette: &Palette,
) -> Rect {
    let width = ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                message.to_owned(),
                FontId::proportional(metrics::BODY_SIZE),
                color(palette.primary),
            )
            .size()
            .x
            + 24.
    });
    let screen = ctx.content_rect();
    let x = anchor
        .x
        .clamp(screen.left(), (screen.right() - width).max(screen.left()));
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .movable(false)
        .interactable(false)
        .fixed_pos(egui::pos2(x, (anchor.y - 42.).max(screen.top())))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(color(palette.popup))
                .stroke(Stroke::new(1., color(palette.completion_border)))
                .corner_radius(8)
                .inner_margin(egui::Margin::symmetric(12, 12))
                .show(ui, |ui| {
                    ui.label(message);
                });
        })
        .response
        .rect
}

fn font_definitions() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    // Неизменённые шрифты; лицензии в assets/fonts/OFL.txt и Hack-LICENSE.txt.
    for (name, family, bytes) in [
        (
            "inter-reference",
            egui::FontFamily::Proportional,
            include_bytes!("../../assets/fonts/Inter-Regular.ttf").as_slice(),
        ),
        (
            "inter-reference-bold",
            egui::FontFamily::Name("inter-reference-bold".into()),
            include_bytes!("../../assets/fonts/Inter-Bold.ttf").as_slice(),
        ),
        (
            super::action_popup::EDITOR_MENU_FONT,
            egui::FontFamily::Name(super::action_popup::EDITOR_MENU_FONT.into()),
            include_bytes!("../../assets/fonts/Inter-EditorPopup-Regular.otf").as_slice(),
        ),
        (
            "jetbrains-mono-reference",
            egui::FontFamily::Monospace,
            include_bytes!("../../assets/fonts/JetBrainsMonoNL-Regular.ttf").as_slice(),
        ),
        (
            "hack-comment-italic",
            super::editor::typography::comment_italic_family(),
            include_bytes!("../../assets/fonts/Hack-Italic.ttf").as_slice(),
        ),
        (
            "jetbrains-comment-italic",
            super::editor::typography::comment_italic_family(),
            include_bytes!("../../assets/fonts/JetBrainsMonoNL-Italic.ttf").as_slice(),
        ),
        (
            super::editor::BOLD_BRACE_FONT,
            egui::FontFamily::Name(super::editor::BOLD_BRACE_FONT.into()),
            include_bytes!("../../assets/fonts/JetBrainsMono-Bold.ttf").as_slice(),
        ),
    ] {
        let data = egui::FontData::from_static(bytes);
        #[cfg(windows)]
        let data = data.tweak(egui::epaint::text::FontTweak {
            // При 13 px инструкции Inter опускают верх «т» на пиксель
            // относительно «н» и «п». У Mono сохраняем привязку к сетке.
            hinting: Some(!name.starts_with("inter-reference")),
            hinting_target: egui::epaint::text::HintingTarget::Smooth(
                egui::epaint::text::SmoothHinting {
                    preserve_linear_metrics: false,
                    symmetric_rendering: false,
                    ..Default::default()
                },
            ),
            subpixel_binning: Some(false),
            ..Default::default()
        });
        fonts
            .font_data
            .insert(name.to_owned(), std::sync::Arc::new(data));
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, name.to_owned());
    }
    comment_font_fallbacks(&mut fonts, "jetbrains-comment-italic");
    fonts
}

fn comment_font_fallbacks(definitions: &mut egui::FontDefinitions, italic: &str) {
    // Одинаковая резервная цепочка у обычного и курсивного текста:
    // отсутствие редкого глифа в TTF не должно скрывать символ.
    let mut fonts = vec![italic.to_owned()];
    if let Some(mono) = definitions.families.get(&egui::FontFamily::Monospace) {
        fonts.extend(mono.iter().cloned());
    }
    definitions
        .families
        .insert(super::editor::typography::comment_italic_family(), fonts);
}

fn prioritize_appearance_fonts(
    definitions: &mut egui::FontDefinitions,
    appearance: msstudio::appearance::AppearanceSettings,
) {
    use msstudio::appearance::{InterfaceFont, MonoFont};
    let primary = match appearance.interface_font {
        InterfaceFont::Inter => "inter-reference",
        InterfaceFont::UbuntuLight => "Ubuntu-Light",
    };
    let mono = match appearance.mono_font {
        MonoFont::JetBrainsMono => "jetbrains-mono-reference",
        MonoFont::Hack => "Hack",
    };
    let italic = match appearance.mono_font {
        MonoFont::JetBrainsMono => "jetbrains-comment-italic",
        MonoFont::Hack => "hack-comment-italic",
    };
    for (family, name) in [
        (egui::FontFamily::Proportional, primary),
        (egui::FontFamily::Monospace, mono),
    ] {
        if let Some(fonts) = definitions.families.get_mut(&family)
            && let Some(index) = fonts.iter().position(|font| font == name)
        {
            let selected = fonts.remove(index);
            fonts.insert(0, selected);
        }
    }
    comment_font_fallbacks(definitions, italic);
}

pub(super) fn group_numeric_literals(context: &egui::Context) -> bool {
    context
        .data(|data| {
            data.get_temp::<msstudio::appearance::AppearanceSettings>(egui::Id::unique(
                "applied-appearance",
            ))
        })
        .unwrap_or_default()
        .group_numeric_literals
}

pub(super) fn apply_appearance(
    context: &egui::Context,
    appearance: msstudio::appearance::AppearanceSettings,
) {
    let id = egui::Id::unique("applied-appearance");
    let previous = context
        .data(|data| data.get_temp::<msstudio::appearance::AppearanceSettings>(id))
        .unwrap_or_default();
    if appearance.interface_font != previous.interface_font
        || appearance.mono_font != previous.mono_font
    {
        // Клонируем только ссылки на данные шрифтов и списки семейств.
        // Дополнительные семейства, уже установленные UI (например, терминалом),
        // сохраняются при изменении приоритета основных шрифтов.
        let mut definitions = context.fonts(|fonts| fonts.definitions().clone());
        prioritize_appearance_fonts(&mut definitions, appearance);
        context.set_fonts(definitions);
        super::project::clear_font_widths(context);
        super::editor::clear_font_layout(context);
        super::logs::selection::clear(context);
        super::continuous_text::clear_galley(context);
    }
    if appearance.editor_scale != previous.editor_scale {
        super::editor::typography::Typography::apply(context, appearance.editor_scale);
        super::editor::clear_font_layout(context);
    }
    let scale = f32::from(appearance.scale.percent()) / 100.;
    if context.zoom_factor() != scale {
        context.set_zoom_factor(scale);
    }
    context.data_mut(|data| data.insert_temp(id, appearance));
    context.request_repaint();
}

pub(super) fn configure_theme(context: &egui::Context, palette: &Palette) {
    // AppearanceSettings is the single source of truth. egui's independent
    // +/-/0 handler would change only its zoom, bypassing persistence.
    context.options_mut(|options| options.zoom_with_keyboard = false);
    context.set_fonts(font_definitions());
    super::editor::typography::Typography::install_comment_italic(context);
    context.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = color(palette.popup);
    visuals.panel_fill = color(palette.window);
    visuals.override_text_color = Some(color(palette.primary));
    visuals.selection.bg_fill = color(palette.selection);
    // egui uses selection.stroke.color for selected text, not just focus.
    // Use the readable foreground rather than the dark tab outline.
    visuals.selection.stroke = Stroke::new(1.0, color(palette.primary));
    visuals.weak_text_color = Some(color(palette.muted));
    visuals.extreme_bg_color = color(palette.island);
    visuals.faint_bg_color = color(palette.alternate);
    visuals.window_stroke = Stroke::new(1.0, color(palette.outline));
    visuals.window_corner_radius = metrics::ISLAND_RADIUS.into();
    visuals.menu_corner_radius = metrics::CONTROL_RADIUS.into();
    for (widget, background) in [
        (&mut visuals.widgets.noninteractive, palette.island),
        (&mut visuals.widgets.inactive, palette.alternate),
        (&mut visuals.widgets.hovered, palette.hover),
        (&mut visuals.widgets.active, palette.selection),
        (&mut visuals.widgets.open, palette.tab),
    ] {
        widget.bg_fill = color(background);
        widget.weak_bg_fill = color(background);
        widget.bg_stroke.color = color(palette.outline);
        widget.fg_stroke.color = color(palette.icon);
        widget.corner_radius = metrics::CONTROL_RADIUS.into();
    }
    #[cfg(windows)]
    {
        // На тёмном фоне стандартная кривая egui усиливает полупрозрачные
        // края штрихов (50% покрытия превращается в 75% непрозрачности).
        visuals.text_options.color_transfer_function =
            egui::epaint::FontColorTransferFunction::Gamma(0.8);
    }
    context.set_visuals(visuals);
    context.global_style_mut(|style| {
        style.spacing.item_spacing = egui::Vec2::ZERO;
        style.override_font_id = Some(FontId::proportional(metrics::BODY_SIZE));
        style.animation_time = 0.0;
    });
}

pub(super) fn island(ui: &Ui, rect: Rect, palette: &Palette) {
    // У обычной темы контур совпадает с заливкой острова. Внутренний
    // контур цветом окна расширил бы зазор на 1 px с каждой стороны.
    ui.painter()
        .rect_filled(rect, metrics::ISLAND_RADIUS, color(palette.island));
}

// Последний целый физический пиксель внутри шапки: не меняет ни её
// высоту, ни положение содержимого и не рисуется поверх зазора островов.
fn header_divider_rect(header: Rect, ppp: f32) -> Rect {
    let left = (header.left() * ppp).ceil();
    let right = (header.right() * ppp).floor();
    let bottom = (header.bottom() * ppp).floor();
    Rect::from_min_max(
        Pos2::new(left / ppp, (bottom - 1.) / ppp),
        Pos2::new(right / ppp, bottom / ppp),
    )
}

pub(super) fn header_divider(ui: &Ui, header: Rect, palette: &Palette) {
    let line = header_divider_rect(header, ui.pixels_per_point());
    if line.is_positive() && line.top() >= header.top() {
        ui.painter()
            .rect_filled(line, 0., color(palette.header_divider));
    }
}

/// Одна физическая колонка пикселей внутри полосы разделителя панелей.
pub(super) fn vertical_splitter_rect(divider: Rect, ppp: f32) -> Rect {
    let x = (divider.center().x * ppp).floor();
    let top = (divider.top() * ppp).ceil();
    let bottom = (divider.bottom() * ppp).floor();
    Rect::from_min_max(
        Pos2::new(x / ppp, top / ppp),
        Pos2::new((x + 1.) / ppp, bottom / ppp),
    )
}

pub(super) fn vertical_splitter_line(ui: &Ui, divider: Rect, palette: &Palette) {
    let line = vertical_splitter_rect(divider, ui.pixels_per_point());
    if line.is_positive() && divider.contains_rect(line) {
        ui.painter()
            .rect_filled(line, 0., color(palette.header_divider));
    }
}

pub(super) fn section(ui: &mut Ui, id: impl egui::AsIdSalt, rect: Rect, layout: Layout) -> Ui {
    let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect).layout(layout));
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    child
}

pub(super) fn text(
    painter: &Painter,
    position: Pos2,
    align: Align2,
    value: &str,
    size: f32,
    rgb: u32,
) {
    painter.text(
        position,
        align,
        value,
        FontId::proportional(size),
        color(rgb),
    );
}

pub(in crate::ui) fn centered_galley(
    painter: &Painter,
    value: &str,
    size: f32,
    rgb: u32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(
        value.to_owned(),
        FontId::proportional(size),
        color(rgb),
        width.max(1.),
    );
    job.halign = egui::Align::Center;
    painter.layout_job(job)
}

pub(super) fn text_width(painter: &Painter, value: &str, size: f32) -> f32 {
    painter
        .layout_no_wrap(value.to_owned(), FontId::proportional(size), Color32::WHITE)
        .size()
        .x
}

pub(super) fn interactive(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    rect: Rect,
    label: &str,
) -> Response {
    control_response(ui, id, rect, label, true)
}

pub(super) fn control_response(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    rect: Rect,
    label: &str,
    enabled: bool,
) -> Response {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

pub(super) fn single_line(
    painter: &eframe::egui::Painter,
    rect: Rect,
    value: &str,
    size: f32,
    rgb: u32,
    align: egui::Align,
) {
    if !rect.is_positive() {
        return;
    }
    let mut job = eframe::egui::text::LayoutJob::simple(
        value.to_owned(),
        eframe::egui::FontId::proportional(size),
        color(rgb),
        rect.width(),
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let painter = painter.with_clip_rect(rect);
    let galley = painter.layout_job(job);
    let origin = egui::Align2([align, egui::Align::Center])
        .align_size_within_rect(galley.size(), rect)
        .min;
    painter.galley(origin, galley, color(rgb));
}

pub(super) fn is_keyboard_event(e: &egui::Event) -> bool {
    matches!(
        e,
        egui::Event::Key { .. }
            | egui::Event::Text(_)
            | egui::Event::Paste(_)
            | egui::Event::Copy
            | egui::Event::Cut
            | egui::Event::Ime(_)
    )
}

/// Tab в немодальном окне не должен отдавать ввод соседнему редактору.
/// Забираем направление до регистрации кнопок: egui иначе заранее
/// передаст фокус следующему виджету, даже после явного request_focus.
#[derive(Clone, Copy)]
pub(super) struct PopupTab {
    forward: bool,
    old: Option<egui::Id>,
}

impl PopupTab {
    pub fn take(ctx: &egui::Context, keyboard: bool) -> Option<Self> {
        if !keyboard {
            return None;
        }
        let forward = ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab) {
                Some(false)
            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Tab) {
                Some(true)
            } else {
                None
            }
        })?;
        let old = ctx.memory_mut(|m| {
            let old = m.focused();
            m.move_focus(egui::FocusDirection::None);
            old
        });
        Some(Self { forward, old })
    }

    /// Обход строится из реально нарисованных кнопок в логическом порядке.
    /// Малые массивы вызывающей стороны не требуют выделения памяти.
    pub fn apply(self, ui: &Ui, mut ids: impl Iterator<Item = (egui::Id, Option<Rect>)> + Clone) {
        let count = ids.clone().count();
        if count == 0 {
            return;
        }
        let at = ids.clone().position(|(id, _)| Some(id) == self.old);
        let next = if self.forward {
            at.map_or(0, |i| (i + 1) % count)
        } else {
            at.map_or(count - 1, |i| (i + count - 1) % count)
        };
        if let Some((id, row)) = ids.nth(next) {
            ui.ctx().memory_mut(|m| m.request_focus(id));
            // Регистрация фокуса после отрисовки пропускает gained_focus.
            // Отдаём запрос именно владельцу ScrollArea этого кадра.
            if let Some(row) = row {
                ui.scroll_to_rect_animation(row, None, egui::style::ScrollAnimation::none());
            }
        }
    }
}

/// Общая оболочка всплывающих окон Islands Dark, без отступов содержимого.
pub(super) fn island_popup_frame(palette: &Palette) -> egui::Frame {
    egui::Frame::new()
        .corner_radius(metrics::POPUP_CORNER_RADIUS)
        .fill(color(palette.popup))
        .stroke(Stroke::new(1., color(palette.outline)))
        .shadow(egui::Shadow {
            offset: [0, 0],
            blur: metrics::POPUP_SHADOW_BLUR,
            spread: 0,
            color: Color32::from_black_alpha(metrics::POPUP_SHADOW_ALPHA),
        })
}

/// JBR Wayland обрезает прямоугольную рамку границей RoundedWindow.
/// Стандартный круглый stroke рисует лишнюю светлую дугу внутри каждого угла.
fn paint_wayland_style_frame(p: &Painter, outer: Rect, inner: Rect, frame: egui::Frame) {
    let radius = frame.corner_radius;
    p.add(frame.shadow.as_shape(outer, radius));
    let middle = outer.with_min_y(inner.top()).with_max_y(inner.bottom());
    // Непересекающиеся области одного силуэта: сглаженные пиксели смешиваются
    // с фоном ровно один раз, даже там, где пересекаются две стороны рамки.
    for (clip, fill) in [
        (inner, frame.fill),
        (outer.with_max_y(inner.top()), frame.stroke.color),
        (outer.with_min_y(inner.bottom()), frame.stroke.color),
        (middle.with_max_x(inner.left()), frame.stroke.color),
        (middle.with_min_x(inner.right()), frame.stroke.color),
    ] {
        p.with_clip_rect(clip).rect_filled(outer, radius, fill);
    }
}

pub(super) const FLOATING_POPUP_HEADER: f32 = 39.;

pub(super) struct FloatingPopupChrome {
    pub body: Rect,
    pub draggable_header: Rect,
    pub hide: Response,
}

/// Общая шапка немодальных окон статус-бара. Заголовок центрируется
/// в свободном от кнопки остатке; эта кнопка не участвует в захвате заголовка.
pub(super) fn floating_popup_chrome(
    ui: &mut Ui,
    outer: Rect,
    caption: &str,
    hide_hint: &str,
    palette: &Palette,
) -> FloatingPopupChrome {
    let frame = island_popup_frame(palette);
    let inner = outer.shrink(frame.stroke.width);
    let header = inner.with_max_y(inner.top() + FLOATING_POPUP_HEADER.min(inner.height()));
    let body = inner.with_min_y(header.bottom());
    let p = ui.painter();
    paint_wayland_style_frame(p, outer, inner, frame);
    let hide = header
        .with_min_x(header.right() - 30.)
        .with_max_x(header.right() - 14.)
        .shrink2(vec2(0., 4.));
    // TitlePanel: the title is centered between its left padding
    // and the action group, not in the entire floating window.
    let title = header
        .with_min_x(header.left() + 10.)
        .with_max_x(header.right() - 38.);
    p.text(
        title.center(),
        Align2::CENTER_CENTER,
        caption,
        FontId::new(
            metrics::BODY_SIZE,
            egui::FontFamily::Name("inter-reference-bold".into()),
        ),
        color(palette.primary),
    );
    let button = control_response(ui, "floating-window-hide", hide, hide_hint, true);
    let center = hide.center();
    if button.hovered() {
        ui.painter().rect_filled(
            Rect::from_center_size(center, vec2(20., 20.)),
            3,
            color(palette.toolbar_hover),
        );
    }
    // TitlePanel centers a 16px icon in integral layout coordinates.
    glyph(
        ui.painter(),
        Icon::HideToolWindow,
        egui::pos2(center.x, header.top() + (header.height() / 2.).floor()),
        16.,
        0xCED0D6,
    );
    action_focus(ui.painter(), hide, &button, true, palette);
    let hide_response = button.on_hover_text(hide_hint);
    FloatingPopupChrome {
        body,
        draggable_header: header.with_max_x(hide.left() - 5.),
        hide: hide_response,
    }
}

pub(super) fn action_focus(
    painter: &Painter,
    rect: Rect,
    response: &Response,
    enabled: bool,
    palette: &Palette,
) {
    // Islands Dark ActionButton.focusedBorderColor (control-brand-border).
    // Проверяем фокус окна и виджета, в том числе возврат фокуса после Escape.
    if enabled && response.has_focus() {
        painter.rect_stroke(
            rect,
            metrics::CONTROL_RADIUS,
            Stroke::new(1., color(palette.accent)),
            StrokeKind::Inside,
        );
    }
}

pub(super) fn toolbar_feedback(
    ui: &Ui,
    rect: Rect,
    response: &Response,
    enabled: bool,
    palette: &Palette,
) {
    let fill = if !enabled {
        None
    } else if action_pressed(response) {
        Some(palette.toolbar_pressed)
    } else if response.hovered() {
        Some(palette.toolbar_hover)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter()
            .rect_filled(rect, metrics::CONTROL_RADIUS, color(fill));
    }
    action_focus(ui.painter(), rect, response, enabled, palette);
}

fn action_pressed(response: &Response) -> bool {
    response.is_pointer_button_down_on()
        && response.ctx.input(|input| {
            input.pointer.primary_down()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|position| response.interact_rect.contains(position))
        })
}

fn darkened(rgb: u32) -> u32 {
    let scale = |shift: u32| (((rgb >> shift) & 0xff) * 215_u32 / 255) << shift;
    scale(16) | scale(8) | scale(0)
}

pub(super) struct IconButton {
    pub icon: Icon,
    pub selected: bool,
    pub danger: bool,
    pub side: f32,
}

impl IconButton {
    pub fn new(icon: Icon) -> Self {
        Self {
            icon,
            selected: false,
            danger: false,
            side: 18.0,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn side(mut self, side: f32) -> Self {
        self.side = side;
        self
    }

    pub fn show(
        self,
        ui: &mut Ui,
        id: impl egui::AsIdSalt,
        rect: Rect,
        label: &str,
        palette: &Palette,
    ) -> Response {
        let response = interactive(ui, id, rect, label);
        let pressed = action_pressed(&response);
        if self.selected || response.hovered() || pressed {
            let fill = match (self.selected, self.danger, pressed) {
                (true, _, true) => darkened(palette.accent),
                (true, _, false) => palette.accent,
                (false, true, true) => darkened(palette.danger),
                (false, true, false) => palette.danger,
                (false, false, true) => palette.toolbar_pressed,
                _ => palette.hover,
            };
            ui.painter()
                .rect_filled(rect, metrics::CONTROL_RADIUS, color(fill));
        }
        action_focus(ui.painter(), rect, &response, ui.is_enabled(), palette);
        let rgb = if self.selected {
            palette.on_accent
        } else {
            palette.icon
        };
        glyph(ui.painter(), self.icon, rect.center(), self.side, rgb);
        response.on_hover_text(label)
    }
}

pub(super) fn toolbar_cell(left: f32, middle: f32) -> Rect {
    let side = metrics::TOOLBAR_BUTTON_SIZE;
    Rect::from_min_size(
        egui::pos2(left, middle - side * 0.5),
        egui::vec2(side, side),
    )
}

/// Отображает описание кнопки и возвращает намерение, не меняя состояние проекта.
pub(super) fn control_action(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    rect: Rect,
    control: Control,
    localization: Localization,
    palette: &Palette,
    side: f32,
) -> Option<Action> {
    let label = localization.text(control.label);
    if !control.enabled {
        control_response(ui, id, rect, label, false).on_hover_text(label);
        glyph(
            ui.painter(),
            control.icon,
            rect.center(),
            side,
            palette.secondary,
        );
        return None;
    }
    let button = IconButton::new(control.icon)
        .selected(control.selected)
        .side(side);
    let button = if control.action == Action::Window(WindowAction::Close) {
        button.danger()
    } else {
        button
    };
    button
        .show(ui, id, rect, label, palette)
        .clicked()
        .then_some(control.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

    #[test]
    fn editor_operators_keep_individual_glyphs() {
        let context = egui::Context::default();
        context.set_fonts(font_definitions());
        context
            .run_headless_ui(egui::RawInput::default(), |ui| {
                ui.ctx().fonts_mut(|fonts| {
                    // Шаг моноширинного шрифта составляет 0,6 em. При 20 px
                    // все глифы имеют одинаковую дробную фазу растеризации.
                    for font_id in [
                        FontId::monospace(20.),
                        FontId::new(20., crate::ui::editor::typography::comment_italic_family()),
                    ] {
                        let mut layout =
                            |text| fonts.layout_no_wrap(text, font_id.clone(), Color32::WHITE);
                        for operator in ["=>", "!=", "===", "->", "++", "<=", "!==", "::"] {
                            let combined = layout(operator.to_owned());
                            assert_eq!(combined.rows[0].glyphs.len(), operator.len());
                            // Сравниваем глифы, а не только их ширину:
                            // лигатура может занимать прежние позиции.
                            for (glyph, chr) in combined.rows[0].glyphs.iter().zip(operator.chars())
                            {
                                let separate = layout(chr.to_string());
                                assert_eq!(
                                    glyph.uv_rect, separate.rows[0].glyphs[0].uv_rect,
                                    "{font_id:?} {operator}"
                                );
                            }
                        }
                    }
                });
            })
            .drop_without_applying_deltas();
    }

    #[cfg(windows)]
    #[test]
    fn inter_lowercase_stems_align_at_native_dpi() {
        let context = egui::Context::default();
        configure_theme(&context, &crate::theme::ISLAND_DARK);
        context
            .run_headless_ui(egui::RawInput::default(), |ui| {
                ui.ctx().fonts_mut(|fonts| {
                    let row = fonts.layout_no_wrap(
                        "тнпш".into(),
                        FontId::proportional(13.),
                        Color32::WHITE,
                    );
                    let atlas = fonts.image();
                    for glyph in &row.rows[0].glyphs {
                        let uv = glyph.uv_rect;
                        let mut ink = (uv.min[1]..uv.max[1]).filter(|&y| {
                            (uv.min[0]..uv.max[0])
                                .any(|x| atlas[(x as usize, y as usize)].a() >= 128)
                        });
                        let top = ink.next().unwrap();
                        let bottom = ink.next_back().unwrap();
                        let baseline = uv.min[1] as i32 - uv.offset.y as i32;
                        assert_eq!(
                            (top as i32 - baseline, bottom as i32 - baseline),
                            (-7, -1),
                            "{}",
                            glyph.chr
                        );
                    }
                });
            })
            .drop_without_applying_deltas();
    }

    #[test]
    fn appearance_font_choices_change_primary_family_without_losing_fallbacks() {
        use msstudio::appearance::{AppearanceSettings, InterfaceFont, MonoFont};
        let settings = AppearanceSettings {
            interface_font: InterfaceFont::UbuntuLight,
            mono_font: MonoFont::Hack,
            ..Default::default()
        };
        let mut fonts = font_definitions();
        prioritize_appearance_fonts(&mut fonts, settings);
        assert_eq!(
            fonts.families[&egui::FontFamily::Proportional][0],
            "Ubuntu-Light"
        );
        assert_eq!(fonts.families[&egui::FontFamily::Monospace][0], "Hack");
        assert!(
            fonts.families[&egui::FontFamily::Proportional].contains(&"inter-reference".into())
        );
        assert!(
            fonts.families[&egui::FontFamily::Monospace]
                .contains(&"jetbrains-mono-reference".into())
        );
    }

    #[test]
    fn editor_comment_italic_has_matching_cells_and_the_same_glyph_fallback() {
        use msstudio::appearance::{AppearanceSettings, MonoFont};
        let family = crate::ui::editor::typography::comment_italic_family();
        for (mono_font, italic_name) in [
            (MonoFont::JetBrainsMono, "jetbrains-comment-italic"),
            (MonoFont::Hack, "hack-comment-italic"),
        ] {
            let context = egui::Context::default();
            let mut fonts = font_definitions();
            prioritize_appearance_fonts(
                &mut fonts,
                AppearanceSettings {
                    mono_font,
                    ..Default::default()
                },
            );
            assert_eq!(fonts.families[&family][0], italic_name);
            assert_eq!(
                fonts.families[&family][1..],
                fonts.families[&egui::FontFamily::Monospace]
            );
            context.set_fonts(fonts);
            context
                .run_headless_ui(egui::RawInput::default(), |ui| {
                    ui.ctx().fonts_mut(|fonts| {
                        let plain = FontId::monospace(13.);
                        let italic = FontId::new(13., family.clone());
                        for ch in ['A', 'Ж', 'λ'] {
                            assert!(fonts.has_glyph(&italic, ch), "{ch}");
                            assert_eq!(
                                fonts.glyph_width(&plain, ch),
                                fonts.glyph_width(&italic, ch),
                                "{ch}"
                            );
                        }
                        // Значок есть в резервном egui-icons даже без
                        // системных шрифтов и опциональных цветных эмодзи.
                        let fallback = egui::special_emojis::GIT;
                        for font in [&plain, &italic] {
                            let faces = fonts.characters(&font.family).get(&fallback).unwrap();
                            assert!(faces.iter().any(|name| name == "egui-icons"));
                            assert!(fonts.has_glyph(font, fallback));
                        }
                        assert_eq!(
                            fonts.glyph_width(&plain, fallback),
                            fonts.glyph_width(&italic, fallback)
                        );
                    });
                })
                .drop_without_applying_deltas();
        }
    }

    #[test]
    fn applying_appearance_preserves_registered_terminal_family() {
        use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
        use msstudio::appearance::{AppearanceSettings, InterfaceFont, MonoFont};
        use std::sync::Arc;

        let context = egui::Context::default();
        configure_theme(&context, &crate::theme::ISLAND_DARK);
        let family = egui::FontFamily::Name("synthetic-terminal-family".into());
        let name = "synthetic-terminal-font";
        let font = egui::FontData::from_static(include_bytes!(
            "../../assets/fonts/JetBrainsMonoNL-Regular.ttf"
        ));
        context.add_font(FontInsert::new(
            name,
            font,
            vec![InsertFontFamily {
                family: family.clone(),
                priority: FontPriority::Highest,
            }],
        ));
        let mut original = None;
        let apply = |ui: &mut Ui, appearance| {
            // Смена после раскладки текста применяется в следующем кадре,
            // как и нажатие «Применить» в открытом окне настроек.
            ui.label("Настройки");
            apply_appearance(ui.ctx(), appearance);
        };
        context
            .run_headless_ui(egui::RawInput::default(), |ui| {
                original = Some(ui.ctx().fonts(|fonts| {
                    let definitions = fonts.definitions();
                    assert_eq!(definitions.families[&family], [name]);
                    definitions.font_data[name].clone()
                }));
                apply(
                    ui,
                    AppearanceSettings {
                        interface_font: InterfaceFont::UbuntuLight,
                        mono_font: MonoFont::Hack,
                        ..Default::default()
                    },
                );
            })
            .drop_without_applying_deltas();
        let original = original.unwrap();
        let check = |ui: &Ui, proportional: &str, monospace: &str| {
            ui.ctx().fonts(|fonts| {
                let definitions = fonts.definitions();
                assert_eq!(definitions.families[&family], [name]);
                assert!(Arc::ptr_eq(&original, &definitions.font_data[name]));
                assert_eq!(
                    definitions.families[&egui::FontFamily::Proportional][0],
                    proportional
                );
                assert_eq!(
                    definitions.families[&egui::FontFamily::Monospace][0],
                    monospace
                );
            });
        };
        context
            .run_headless_ui(egui::RawInput::default(), |ui| {
                check(ui, "Ubuntu-Light", "Hack");
                apply(ui, AppearanceSettings::default());
            })
            .drop_without_applying_deltas();
        context
            .run_headless_ui(egui::RawInput::default(), |ui| {
                check(ui, "inter-reference", "jetbrains-mono-reference");
            })
            .drop_without_applying_deltas();
    }

    #[test]
    fn reference_fonts_are_primary_and_support_russian() {
        let definitions = font_definitions();
        assert_eq!(
            definitions.families[&egui::FontFamily::Proportional][0],
            "inter-reference"
        );
        assert_eq!(
            definitions.families[&egui::FontFamily::Monospace][0],
            "jetbrains-mono-reference"
        );
        let popup = egui::FontFamily::Name(super::super::action_popup::EDITOR_MENU_FONT.into());
        assert_eq!(
            definitions.families[&popup],
            [super::super::action_popup::EDITOR_MENU_FONT]
        );
        #[cfg(windows)]
        for name in [
            "inter-reference",
            "inter-reference-bold",
            "jetbrains-mono-reference",
            crate::ui::editor::BOLD_BRACE_FONT,
        ] {
            let tweak = &definitions.font_data[name].tweak;
            assert_eq!(tweak.subpixel_binning, Some(false));
            assert!(matches!(tweak.hinting_target,
                egui::epaint::text::HintingTarget::Smooth(hint) if !hint.preserve_linear_metrics));
        }
        let context = egui::Context::default();
        context.set_fonts(definitions);
        context
            .run_headless_ui(egui::RawInput::default(), |ui| {
                let alphabet =
                    "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ абвгдеёжзийклмнопрстуфхцчшщъыьэюя";
                assert!(
                    ui.ctx()
                        .fonts_mut(|fonts| fonts.has_glyphs(&FontId::proportional(13.), alphabet))
                );
                assert!(
                    ui.ctx()
                        .fonts_mut(|fonts| fonts.has_glyphs(&FontId::monospace(13.), alphabet))
                );
                assert!(ui.ctx().fonts_mut(|fonts| {
                    fonts.has_glyphs(&FontId::new(13., popup.clone()), alphabet)
                }));
                assert!(ui.ctx().fonts_mut(|fonts| {
                    fonts.has_glyphs(&FontId::new(13., popup.clone()), "Ctrl+X Ctrl+C Ctrl+V ⌘⇧…")
                }));
            })
            .drop_without_applying_deltas();
    }
}

#[cfg(test)]
mod header_divider_tests {
    use super::*;

    #[test]
    fn header_divider_is_one_physical_pixel_inside_each_island() {
        let header = Rect::from_min_max(Pos2::new(43., 43.), Pos2::new(310.25, 84.));
        let editor = header.translate(egui::vec2(header.width() + metrics::ISLAND_GAP, 0.));
        for ppp in [1., 1.25, 1.5, 2.] {
            let project_line = header_divider_rect(header, ppp);
            let editor_line = header_divider_rect(editor, ppp);
            for (bounds, line) in [(header, project_line), (editor, editor_line)] {
                assert!(bounds.contains_rect(line));
                assert!((line.height() * ppp - 1.).abs() < 0.0001);
                assert!(bounds.bottom() - line.bottom() < 1. / ppp);
                for coordinate in [line.left(), line.right(), line.top(), line.bottom()] {
                    let px = coordinate * ppp;
                    assert!((px - px.round()).abs() < 0.0001);
                }
            }
            assert_eq!(project_line.bottom(), editor_line.bottom());
            assert!(project_line.right() < editor_line.left());
        }
    }
}
