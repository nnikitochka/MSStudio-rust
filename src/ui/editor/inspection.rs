//! Плавающий индикатор проверок. Использует только опубликованный снимок
//! текущего документа, не запускает парсер и не меняет область прокрутки.
use crate::ui::keymap;
use eframe::egui::{Align2, Context, Id, Pos2, Rect, Response, Sense, Stroke, Ui, pos2, vec2};
use msstudio::keymap::ActionId;

use crate::{
    localization::Key,
    presentation::{
        Action, DiagnosticDirection, EditorDocument, EditorInput, PanelId, SyntaxStatus,
    },
    theme::{EditorPalette, metrics},
    workspace::SyntaxFormat,
};

use super::{DocumentUpdate, Studio, color, surface::Surface, text, text_width};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Indicator {
    Clean,
    Checking,
    Incomplete,
    Findings {
        warnings_only: bool,
        count: usize,
        other_warnings: usize,
        pending: bool,
        partial: bool,
    },
}

impl Indicator {
    fn new(status: &SyntaxStatus, current: bool) -> Self {
        let pending = status.pending || !current;
        let errors = status.errors;
        let warnings = status.warnings;
        if pending && status.checked && status.unavailable {
            Self::Incomplete
        } else if errors > 0 || warnings > 0 {
            Self::Findings {
                warnings_only: errors == 0,
                count: if errors == 0 { warnings } else { errors },
                other_warnings: if errors > 0 { warnings } else { 0 },
                pending,
                partial: status.limited || status.unavailable || status.uncertain,
            }
        } else if !status.checked {
            Self::Checking
        } else if status.limited || status.unavailable || status.uncertain {
            Self::Incomplete
        } else {
            Self::Clean
        }
    }

    fn navigable(self) -> bool {
        matches!(self, Self::Findings { pending: false, .. })
    }

    fn secondary(self) -> Option<Self> {
        match self {
            Self::Findings {
                other_warnings: count,
                pending,
                partial,
                ..
            } if count > 0 => Some(Self::Findings {
                warnings_only: true,
                count,
                other_warnings: 0,
                pending,
                partial,
            }),
            _ => None,
        }
    }

    fn count(self) -> Option<String> {
        match self {
            Self::Findings { count, partial, .. } => Some(if partial {
                format!("≥{count}")
            } else {
                count.to_string()
            }),
            _ => None,
        }
    }
}

/// Одна фактическая область для перекрывающихся поверхностей редактора.
pub(super) fn control_bounds(ctx: &Context, owner: Id) -> Option<Rect> {
    super::overlay_hit::Layer::Inspection.previous(ctx, owner)
}

pub(super) fn exclude_presses(ctx: &Context, owner: Id, surface: &mut Surface<'_>) {
    if let Some(bounds) = control_bounds(ctx, owner) {
        surface.exclude_control_presses(bounds);
    }
}

/// Сокращаем только трек вертикальной полосы, не её viewport и не
/// горизонтальную ось. Это штатный ScrollArea API для плавающих заголовков.
pub(super) fn scrollbar_track(content: Rect, supported: bool) -> Option<Rect> {
    (supported
        && Geometry::new(content, None, false, None).is_some()
        && content.height() > metrics::INSPECTION_HEIGHT)
        .then(|| content.with_min_y(content.top() + metrics::INSPECTION_HEIGHT))
}

#[derive(Clone, Copy)]
struct Geometry {
    bounds: Rect,
    status: Rect,
    previous: Option<Rect>,
    next: Option<Rect>,
    compact: bool,
}

impl Geometry {
    fn new(
        rect: Rect,
        count_width: Option<f32>,
        navigation: bool,
        caret: Option<Pos2>,
    ) -> Option<Self> {
        let padding = metrics::INSPECTION_PADDING;
        let height = metrics::INSPECTION_HEIGHT;
        let icon = metrics::INSPECTION_ICON;
        let nav = metrics::INSPECTION_NAV;
        let single = icon + padding * 2.;
        let status_width = count_width.map_or(single, |width| {
            icon + 2. * metrics::INSPECTION_COUNT_PADDING + metrics::INSPECTION_COUNT_GAP + width
        });
        let width = status_width + if navigation { nav * 2. } else { 0. } + padding * 2.;
        let right = rect.right() - metrics::INSPECTION_RIGHT;
        if rect.height() < height
            || rect.width() < single + padding * 2. + metrics::INSPECTION_RIGHT
        {
            return None;
        }
        let expanded = Rect::from_min_size(pos2(right - width, rect.top()), vec2(width, height));
        let compact =
            expanded.left() < rect.left() || caret.is_some_and(|point| expanded.contains(point));
        let bounds = if compact {
            Rect::from_min_size(
                pos2(right - single - padding * 2., rect.top()),
                vec2(single + padding * 2., height),
            )
        } else {
            expanded
        };
        let status = Rect::from_min_size(
            bounds.min + vec2(padding, padding),
            vec2(
                if compact { single } else { status_width },
                height - 2. * padding,
            ),
        );
        let previous = (navigation && !compact)
            .then(|| Rect::from_min_size(status.right_top(), vec2(nav, status.height())));
        let next =
            previous.map(|previous| Rect::from_min_size(previous.right_top(), previous.size()));
        Some(Self {
            bounds,
            status,
            previous,
            next,
            compact,
        })
    }
}

fn geometry_for(
    ui: &Ui,
    rect: Rect,
    indicator: Indicator,
    caret: Option<Pos2>,
) -> Option<Geometry> {
    let count = indicator.count();
    Geometry::new(
        rect,
        count.as_deref().map(|count| {
            let first = text_width(ui.painter(), count, metrics::SMALL_SIZE);
            first
                + indicator
                    .secondary()
                    .and_then(Indicator::count)
                    .map_or(0., |other| {
                        metrics::INSPECTION_ICON
                            + 2. * metrics::INSPECTION_COUNT_PADDING
                            + metrics::INSPECTION_COUNT_GAP
                            + text_width(ui.painter(), &other, metrics::SMALL_SIZE)
                    })
        }),
        matches!(indicator, Indicator::Findings { .. }),
        caret,
    )
}

/// Перед применением текстового ввода проверяем и видимую геометрию
/// текущего кадра, а не только ранее опубликованный hit-rect.
pub(super) fn candidate_bounds(
    ui: &Ui,
    rect: Rect,
    status: Option<&SyntaxStatus>,
    caret: Option<Pos2>,
    composing: bool,
) -> Option<Rect> {
    geometry_for(ui, rect, Indicator::new(status?, !composing), caret).map(|g| g.bounds)
}

impl Studio {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn inspection_widget(
        &self,
        ui: &mut Ui,
        rect: Rect,
        active: &EditorDocument,
        status: Option<&SyntaxStatus>,
        owner: Id,
        caret: Option<Pos2>,
        composing: bool,
        update: Option<&DocumentUpdate>,
        actions: &mut Vec<Action>,
    ) {
        let Some(status) = status else {
            if ui.is_enabled() {
                super::overlay_hit::Layer::Inspection.remember(ui.ctx(), owner, None);
            }
            return;
        };
        let current = !composing
            && update.is_none_or(|update| {
                update.as_ref().map_or(true, |batch| {
                    batch.commands.iter().all(EditorInput::permitted_read_only)
                })
            });
        let indicator = Indicator::new(status, current);
        let count = indicator.count();
        let geometry = geometry_for(ui, rect, indicator, caret);
        let Some(g) = geometry else {
            if ui.is_enabled() {
                super::overlay_hit::Layer::Inspection.remember(ui.ctx(), owner, None);
            }
            return;
        };
        if ui.is_enabled() {
            super::overlay_hit::Layer::Inspection.remember(ui.ctx(), owner, Some(g.bounds));
        }
        if ui.rect_contains_pointer(g.bounds) {
            ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::Default);
        }
        let painter = ui.painter().with_clip_rect(rect);
        let palette = &self.palette.editor;
        painter.rect_filled(g.bounds, 0., color(self.palette.island));

        let label = match indicator {
            Indicator::Clean => Key::InspectionNoProblems,
            Indicator::Checking => Key::InspectionPending,
            Indicator::Incomplete => Key::InspectionPartial,
            Indicator::Findings { .. } => Key::InspectionProblems,
        };
        let response = ui.interact(g.status, owner.with("inspection-status"), Sense::click());
        response.widget_info(|| {
            eframe::egui::WidgetInfo::labeled(
                eframe::egui::Role::Button,
                ui.is_enabled(),
                self.localization.text(label),
            )
        });
        background(&painter, g.status, &response, palette);
        let count = count.as_deref().filter(|_| !g.compact);
        let icon_center = if count.is_some() {
            pos2(
                g.status.left()
                    + metrics::INSPECTION_COUNT_PADDING
                    + metrics::INSPECTION_ICON * 0.5,
                g.status.center().y,
            )
        } else {
            g.status.center()
        };
        let icon_painter = &painter;
        let mut center = icon_center;
        for item in [
            Some(indicator),
            indicator.secondary().filter(|_| !g.compact),
        ]
        .into_iter()
        .flatten()
        {
            paint_indicator(icon_painter, center, item, palette, self.palette.island);
            if let Some(label) = item.count().filter(|_| !g.compact) {
                text(
                    icon_painter,
                    center
                        + vec2(
                            metrics::INSPECTION_ICON * 0.5 + metrics::INSPECTION_COUNT_GAP,
                            0.,
                        ),
                    Align2::LEFT_CENTER,
                    &label,
                    metrics::SMALL_SIZE,
                    palette.inspection_foreground,
                );
                center.x += metrics::INSPECTION_ICON
                    + 2. * metrics::INSPECTION_COUNT_PADDING
                    + metrics::INSPECTION_COUNT_GAP
                    + text_width(icon_painter, &label, metrics::SMALL_SIZE);
            }
        }
        let response =
            response.on_hover_ui(|ui| self.inspection_detail(ui, status, indicator, current));
        // Как в TrafficLightAction IDEA, тот же клик переключает нижний
        // Problems независимо от фокуса; диагностика не дублируется.
        if response.clicked() {
            actions.push(Action::TogglePanel(PanelId::Problems));
        }
        for (area, direction, key) in [
            (
                g.previous,
                DiagnosticDirection::Previous,
                Key::InspectionPrevious,
            ),
            (g.next, DiagnosticDirection::Next, Key::InspectionNext),
        ] {
            if let Some(area) = area {
                let shortcut = keymap::label(
                    ui.ctx(),
                    if direction == DiagnosticDirection::Next {
                        ActionId::NextDiagnostic
                    } else {
                        ActionId::PreviousDiagnostic
                    },
                );
                let template = self.localization.text(key);
                let label = if shortcut.is_empty() {
                    template.replace(" ({shortcut})", "")
                } else {
                    template.replace("{shortcut}", &shortcut)
                };
                let response = ui.interact(
                    area,
                    owner.with(key as u32),
                    if indicator.navigable() {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                );
                response.widget_info(|| {
                    eframe::egui::WidgetInfo::labeled(
                        eframe::egui::Role::Button,
                        ui.is_enabled() && indicator.navigable(),
                        &label,
                    )
                });
                background(&painter, area, &response, palette);
                let center = area.center();
                let dy = if direction == DiagnosticDirection::Next {
                    1.
                } else {
                    -1.
                };
                painter.line_segment(
                    [
                        center + vec2(-3.5, -1.75 * dy),
                        center + vec2(0., 1.75 * dy),
                    ],
                    Stroke::new(1., color(palette.inspection_arrow)),
                );
                painter.line_segment(
                    [center + vec2(0., 1.75 * dy), center + vec2(3.5, -1.75 * dy)],
                    Stroke::new(1., color(palette.inspection_arrow)),
                );
                if response.on_hover_text(label).clicked() && indicator.navigable() && current {
                    actions.push(Action::NavigateDiagnostic(active.id, direction));
                }
            }
        }
    }

    fn inspection_detail(
        &self,
        ui: &mut Ui,
        status: &SyntaxStatus,
        indicator: Indicator,
        current: bool,
    ) {
        ui.set_max_width(320.);
        let (ok, errors, incomplete, incomplete_errors, explanation, limit, unavailable) =
            match status.format {
                SyntaxFormat::Yaml => (
                    Key::YamlStatusOk,
                    Key::YamlStatusErrors,
                    Key::YamlStatusPartial,
                    Key::YamlStatusPartialErrors,
                    Key::YamlStatusExplanation,
                    Key::YamlResourceLimit,
                    Key::YamlUnavailable,
                ),
                SyntaxFormat::Toml => (
                    Key::TomlStatusOk,
                    Key::TomlStatusErrors,
                    Key::TomlStatusPartial,
                    Key::TomlStatusPartialErrors,
                    Key::TomlStatusExplanation,
                    Key::TomlResourceLimit,
                    Key::TomlUnavailable,
                ),
                SyntaxFormat::Properties => (
                    Key::PropertiesStatusOk,
                    Key::PropertiesStatusErrors,
                    Key::PropertiesStatusPartial,
                    Key::PropertiesStatusPartialErrors,
                    Key::PropertiesStatusExplanation,
                    Key::PropertiesResourceLimit,
                    Key::PropertiesUnavailable,
                ),
                SyntaxFormat::Json => (
                    Key::JsonStatusOk,
                    Key::JsonStatusErrors,
                    Key::JsonStatusPartial,
                    Key::JsonStatusPartialErrors,
                    Key::JsonStatusExplanation,
                    Key::JsonResourceLimit,
                    Key::JsonUnavailable,
                ),
                SyntaxFormat::Snbt => (
                    Key::NbtSnbtStatusOk,
                    Key::NbtSnbtStatusErrors,
                    Key::NbtSnbtStatusPartial,
                    Key::NbtSnbtStatusPartialErrors,
                    Key::NbtSnbtStatusExplanation,
                    Key::NbtSnbtLimit,
                    Key::NbtSnbtUnavailable,
                ),
                SyntaxFormat::Hocon => (
                    Key::HoconStatusOk,
                    Key::HoconStatusErrors,
                    Key::HoconStatusPartial,
                    Key::HoconStatusPartialErrors,
                    Key::HoconStatusExplanation,
                    Key::HoconResourceLimit,
                    Key::HoconUnavailable,
                ),
                SyntaxFormat::Provider(_) => (
                    Key::ScriptStatusOk,
                    Key::ScriptStatusErrors,
                    Key::ScriptStatusPartial,
                    Key::ScriptStatusPartialErrors,
                    Key::LanguageProviderStatusExplanation,
                    Key::ScriptResourceLimit,
                    Key::LanguageProviderUnavailable,
                ),
                SyntaxFormat::Script(kind) => (
                    Key::ScriptStatusOk,
                    Key::ScriptStatusErrors,
                    Key::ScriptStatusPartial,
                    Key::ScriptStatusPartialErrors,
                    if kind == msstudio::script::ScriptKind::Batch {
                        Key::BatchStatusExplanation
                    } else {
                        Key::ShellStatusExplanation
                    },
                    Key::ScriptResourceLimit,
                    Key::ScriptUnavailable,
                ),
            };
        let pending = (status.pending || !current) && !(status.checked && status.unavailable);
        let count = if status.errors == 0 {
            status.warnings
        } else {
            status.errors
        };
        let partial = status.limited || status.unavailable || status.uncertain;
        let key = if pending {
            if count > 0 {
                Key::SyntaxCheckingErrors
            } else {
                Key::SyntaxChecking
            }
        } else {
            match indicator {
                Indicator::Clean => ok,
                Indicator::Incomplete => incomplete,
                Indicator::Findings {
                    warnings_only: true,
                    ..
                } => Key::SyntaxWarnings,
                Indicator::Findings { .. } if partial => incomplete_errors,
                Indicator::Findings { .. } => errors,
                Indicator::Checking => Key::SyntaxChecking,
            }
        };
        ui.strong(
            self.localization
                .text(key)
                .replace("{count}", &count.to_string())
                .replace("{format}", status.format.name()),
        );
        if status.errors > 0 && status.warnings > 0 {
            ui.label(
                self.localization
                    .text(Key::SyntaxWarnings)
                    .replace("{count}", &status.warnings.to_string())
                    .replace("{format}", status.format.name()),
            );
        }
        if pending {
            ui.label(self.localization.text(Key::SyntaxCheckingExplanation));
            return;
        }
        ui.label(self.localization.text(explanation));
        if let Some(first) = status.first_error.as_ref() {
            ui.label(self.syntax_error_location(
                status.format,
                first.kind,
                first.reason.as_ref(),
                first.line,
                first.column,
            ));
        }
        for (show, key) in [
            (status.limited, limit),
            (status.unavailable, unavailable),
            (
                status.uncertain,
                if status.format == SyntaxFormat::Yaml {
                    Key::ExtensionPartial
                } else {
                    Key::ScriptUncertain
                },
            ),
        ] {
            if show {
                ui.label(self.localization.text(key));
            }
        }
    }
}

fn background(
    painter: &eframe::egui::Painter,
    rect: Rect,
    response: &Response,
    palette: &EditorPalette,
) {
    let fill = if response.is_pointer_button_down_on() {
        Some(palette.inspection_pressed)
    } else if response.hovered() {
        Some(palette.inspection_hover)
    } else {
        None
    };
    if let Some(fill) = fill {
        painter.rect_filled(rect.shrink(1.), metrics::INSPECTION_RADIUS, color(fill));
    }
}

// Геометрия 16x16 взята из соответствующих ресурсов expui IntelliJ.
// Вектор рисуется без загрузки отдельной текстуры и без новых зависимостей.
fn paint_indicator(
    painter: &eframe::egui::Painter,
    center: Pos2,
    indicator: Indicator,
    palette: &EditorPalette,
    background: u32,
) {
    match indicator {
        Indicator::Clean => {
            painter.add(eframe::egui::Shape::line(
                vec![
                    center + vec2(-5., 0.5),
                    center + vec2(-2., 3.5),
                    center + vec2(4.5, -3.),
                ],
                Stroke::new(2., color(palette.inspection_ok)),
            ));
        }
        Indicator::Findings {
            warnings_only: false,
            ..
        } => {
            painter.circle_filled(center, 6., color(palette.inspection_error));
            painter.line_segment(
                [center + vec2(0., -3.), center],
                Stroke::new(1.8, color(background)),
            );
            painter.circle_filled(center + vec2(0., 3.), 0.9, color(background));
        }
        Indicator::Incomplete
        | Indicator::Findings {
            warnings_only: true,
            ..
        } => {
            painter.add(eframe::egui::Shape::convex_polygon(
                vec![
                    center + vec2(0., -6.),
                    center + vec2(6., 5.),
                    center + vec2(-6., 5.),
                ],
                color(palette.inspection_warning),
                Stroke::NONE,
            ));
            painter.line_segment(
                [center + vec2(0., -2.5), center + vec2(0., 0.5)],
                Stroke::new(1.4, color(background)),
            );
            painter.circle_filled(center + vec2(0., 3.), 0.8, color(background));
        }
        Indicator::Checking => {
            let ink = color(palette.inspection_foreground);
            let ellipse = (0..=24)
                .map(|i| {
                    let t = (i as f32 / 24.) * std::f32::consts::TAU;
                    center + vec2(5.5 * t.cos(), 3.5 * t.sin())
                })
                .collect();
            painter.add(eframe::egui::Shape::line(ellipse, Stroke::new(1., ink)));
            painter.circle_stroke(center, 1.5, Stroke::new(1., ink));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::PreviewText;
    use std::path::Path;

    #[test]
    fn current_document_drives_state_and_never_promotes_old_errors() {
        for (path, good, broken) in [
            ("probe.yml", "name: ok\n", "name: [1,\n"),
            ("probe.toml", "name = 1\n", "name = [1,\n"),
            ("probe.properties", "name=ok\n", "name=\\u1X00\n"),
            ("probe.json", "{\"name\":1}", "{\"name\":}"),
            ("probe.conf", "name = ok\n", "name = {\n"),
            ("probe.sh", "echo ok\n", "if then\n"),
            ("probe.bat", "@echo off\r\n", "echo test |\r\n"),
        ] {
            let clean = PreviewText::for_path(good.into(), Path::new(path));
            let invalid = PreviewText::for_path(broken.into(), Path::new(path));
            let clean = SyntaxStatus::from_document(&clean).expect(path);
            let invalid = SyntaxStatus::from_document(&invalid).expect(path);
            assert_eq!(
                Indicator::new(&clean, false),
                Indicator::new(&clean, true),
                "{path}"
            );
            assert!(
                matches!(
                    Indicator::new(&clean, true),
                    Indicator::Clean | Indicator::Incomplete
                ),
                "{path}"
            );
            assert_eq!(
                Indicator::new(&invalid, false).count(),
                Indicator::new(&invalid, true).count(),
                "{path}"
            );
            assert!(!Indicator::new(&invalid, false).navigable());
            let state = Indicator::new(&invalid, true);
            assert!(
                matches!(state, Indicator::Findings { .. } | Indicator::Incomplete),
                "{path}: {state:?}"
            );
            assert_eq!(state.navigable(), invalid.errors > 0);
        }
    }

    #[test]
    fn incomplete_pending_and_authoritative_counts_remain_distinct() {
        let mut status = SyntaxStatus {
            checked: true,
            format: SyntaxFormat::Yaml,
            errors: 3,
            warnings: 0,
            pending: false,
            limited: false,
            unavailable: false,
            uncertain: false,
            first_error: None,
        };
        assert_eq!(Indicator::new(&status, true).count().as_deref(), Some("3"));
        status.warnings = 2;
        let mixed = Indicator::new(&status, true);
        assert!(mixed.navigable());
        assert_eq!(mixed.count().as_deref(), Some("3"));
        assert_eq!(
            mixed.secondary().and_then(Indicator::count).as_deref(),
            Some("2")
        );
        status.warnings = 0;
        status.pending = true;
        assert_eq!(Indicator::new(&status, true).count().as_deref(), Some("3"));
        assert!(!Indicator::new(&status, true).navigable());
        assert_eq!(Indicator::new(&status, false).count().as_deref(), Some("3"));
        status.unavailable = true;
        assert_eq!(Indicator::new(&status, true), Indicator::Incomplete);
        assert!(!Indicator::new(&status, false).navigable());
        status.unavailable = false;
        status.pending = false;
        status.limited = true;
        assert_eq!(Indicator::new(&status, true).count().as_deref(), Some("≥3"));
        assert!(Indicator::new(&status, true).navigable());
        status.errors = 0;
        assert_eq!(Indicator::new(&status, true), Indicator::Incomplete);
    }

    #[test]
    fn reserved_track_changes_only_vertical_start_and_not_document_extent() {
        let view = Rect::from_min_size(pos2(200., 80.), vec2(700., 500.));
        let track = scrollbar_track(view, true).unwrap();
        assert_eq!(track.left(), view.left());
        assert_eq!(track.right(), view.right());
        assert_eq!(track.bottom(), view.bottom());
        assert_eq!(track.top(), view.top() + metrics::INSPECTION_HEIGHT);
        assert!(scrollbar_track(view, false).is_none());
        assert!(
            scrollbar_track(
                view.with_max_y(view.top() + metrics::INSPECTION_HEIGHT),
                true
            )
            .is_none()
        );
    }

    #[test]
    fn top_right_geometry_is_compact_at_caret_and_does_not_change_viewport() {
        let view = Rect::from_min_size(pos2(200., 80.), vec2(700., 500.));
        let full = Geometry::new(view, Some(12.), true, None).unwrap();
        assert_eq!(
            full.bounds.right(),
            view.right() - metrics::INSPECTION_RIGHT
        );
        assert!(view.contains_rect(full.bounds));
        assert!(full.previous.is_some() && full.next.is_some());
        assert_eq!(full.status.right(), full.previous.unwrap().left());
        assert_eq!(full.previous.unwrap().right(), full.next.unwrap().left());
        let compact = Geometry::new(view, Some(12.), true, Some(full.bounds.center())).unwrap();
        assert!(compact.compact && compact.previous.is_none() && compact.next.is_none());
        assert_eq!(compact.bounds.right(), full.bounds.right());
        assert!(compact.bounds.width() < full.bounds.width());
        let clear = Geometry::new(view, None, false, None).unwrap();
        assert!(!clear.compact && clear.previous.is_none());
        assert_eq!(clear.bounds, compact.bounds);
        assert!(Geometry::new(view.with_max_x(view.left() + 10.), Some(12.), true, None).is_none());
    }
}
