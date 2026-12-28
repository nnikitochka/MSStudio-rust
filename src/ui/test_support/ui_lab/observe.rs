//! Test-only observations of the widgets actually painted by egui.
use eframe::egui::{self, Id, Rect, Response, Ui};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Observation {
    pub id: String,
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub enabled: bool,
    pub focused: bool,
    pub hovered: bool,
    pub vertical_scroll: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll: Option<ScrollObservation>,
}

/// The initial and final actual offsets of one rendered scroll area. The
/// initial position survives warm-up/measurement frames, not a new Context.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ScrollObservation {
    pub initial_y: f32,
    pub offset_y: f32,
    pub maximum_y: f32,
}

fn memory() -> Id {
    Id::unique("ui-lab-observations")
}
pub fn begin(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(memory(), Vec::<Observation>::new()));
}
pub fn take(ctx: &egui::Context) -> Vec<Observation> {
    ctx.data_mut(|d| {
        d.remove_temp::<Vec<Observation>>(memory())
            .unwrap_or_default()
    })
}
pub fn bounds(r: Rect) -> [f32; 4] {
    [r.left(), r.top(), r.right(), r.bottom()]
}
pub fn rect(a: [f32; 4]) -> Rect {
    Rect::from_min_max(egui::pos2(a[0], a[1]), egui::pos2(a[2], a[3]))
}
pub(in crate::ui) fn response(ui: &Ui, id: &str, response: &Response) {
    record(
        ui,
        id,
        response.rect,
        response.enabled(),
        response.has_focus(),
        response.hovered(),
        false,
    );
}
pub(in crate::ui) fn scroll_response(ui: &Ui, id: &str, response: &Response) {
    record(
        ui,
        id,
        response.rect,
        response.enabled(),
        response.has_focus(),
        response.hovered(),
        true,
    );
}
pub(in crate::ui) fn region(ui: &Ui, id: &str, rect: Rect) {
    record(ui, id, rect, true, false, false, false);
}
pub(in crate::ui) fn scroll<T>(ui: &Ui, id: &str, output: &egui::scroll_area::ScrollAreaOutput<T>) {
    // Do not sample sizing passes or ordinary UI tests without the lab.
    if ui.is_sizing_pass() || !ui.is_visible() {
        return;
    }
    let visible = output.inner_rect.intersect(ui.clip_rect());
    if !visible.is_finite() || !visible.is_positive() {
        return;
    }
    region(ui, id, output.inner_rect);
    ui.ctx().data_mut(|data| {
        let Some(mut rows) = data.remove_temp::<Vec<Observation>>(memory()) else {
            return;
        };
        let key = Id::unique(("ui-lab-scroll-observation", id));
        let offset_y = output.state.clamped_offset().y;
        let initial_y = data.get_temp::<f32>(key).unwrap_or(offset_y);
        data.insert_temp(key, initial_y);
        if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
            row.scroll = Some(ScrollObservation {
                initial_y,
                offset_y,
                maximum_y: (output.content_size.y - output.inner_rect.height()).max(0.),
            });
        }
        data.insert_temp(memory(), rows);
    });
}

fn hidden_by_vertical_scroll(rect: Rect, clip: Rect, vertical_scroll: bool) -> bool {
    // A child laid out below/above a scroll viewport is not a clipping
    // failure. Its required control still has to be reached in another
    // actual frame. Preserve malformed and horizontal-only observations.
    vertical_scroll
        && rect.is_finite()
        && rect.is_positive()
        && clip.is_finite()
        && (clip.bottom() <= clip.top()
            || rect.bottom() <= clip.top()
            || rect.top() >= clip.bottom())
}

fn record(
    ui: &Ui,
    id: &str,
    rect: Rect,
    enabled: bool,
    focused: bool,
    hovered: bool,
    vertical_scroll: bool,
) {
    let clip = ui.clip_rect();
    if ui.is_sizing_pass()
        || !ui.is_visible()
        || hidden_by_vertical_scroll(rect, clip, vertical_scroll)
    {
        return;
    }
    ui.ctx().data_mut(|data| {
        if let Some(mut rows) = data.remove_temp::<Vec<Observation>>(memory()) {
            let item = Observation {
                id: id.into(),
                rect: bounds(rect),
                clip: bounds(clip),
                enabled,
                focused,
                hovered,
                vertical_scroll,
                scroll: None,
            };
            if let Some(before) = rows.iter_mut().find(|r| r.id == id) {
                *before = item;
            } else {
                rows.push(item);
            }
            data.insert_temp(memory(), rows);
        }
    });
}

#[derive(Clone, Debug, Serialize)]
pub struct Text {
    pub text: String,
    pub rect: [f32; 4],
    pub clip: [f32; 4],
}
/// Reachability is deliberately not a union of arbitrary observations from
/// earlier frames. Retain only the known scrollable controls and their
/// container/text evidence, keeping each sample tied to its actual frame.
#[derive(Default)]
pub(super) struct History {
    pub(super) frames: Vec<ReachabilityFrame>,
}

pub(super) struct ReachabilityFrame {
    pub(super) rows: Vec<Observation>,
    pub(super) texts: Vec<Text>,
}

impl History {
    pub(super) fn record(&mut self, rows: &[Observation], texts: &[Text]) {
        use crate::localization::{Key, Localization};
        let language = Localization::russian();
        let scroll_labels = [
            Key::RunSettingsTitle,
            Key::MaterialsTitle,
            Key::MaterialsLoading,
            Key::MaterialsNoSource,
            Key::MaterialsEmpty,
        ]
        .map(|key| language.text(key));
        let rows: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(
                    row.id.as_str(),
                    "run.body"
                        | "run.scroll.viewport"
                        | "run.jvm.initial"
                        | "run.jvm.maximum"
                        | "run.program.arguments"
                        | "run.java.combo"
                        | "run.java.refresh"
                        | "run.java.path"
                        | "run.java.add"
                        | "run.java.browse"
                        | "materials.body"
                        | "materials.list"
                )
            })
            .cloned()
            .collect();
        if rows.is_empty() {
            return;
        }
        let texts = texts
            .iter()
            .filter(|text| {
                scroll_labels.contains(&text.text.as_str())
                    || text.text.starts_with("FIXTURE_MATERIAL_")
            })
            .cloned()
            .collect();
        // Bounded even if a future scenario increases its frame sequence.
        const MAX_REACHABILITY_FRAMES: usize = 64;
        if self.frames.len() == MAX_REACHABILITY_FRAMES {
            self.frames.remove(0);
        }
        self.frames.push(ReachabilityFrame { rows, texts });
    }
}

pub fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<Text> {
    fn visit(shape: &egui::Shape, clip: Rect, out: &mut Vec<Text>) {
        match shape {
            egui::Shape::Vec(children) => {
                for shape in children {
                    visit(shape, clip, out);
                }
            }
            egui::Shape::Text(text) => {
                let rect = text.visual_bounding_rect();
                if rect.is_finite() && rect.is_positive() && rect.intersects(clip) {
                    out.push(Text {
                        text: text.galley.text().to_owned(),
                        rect: bounds(rect),
                        clip: bounds(clip),
                    });
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for shape in shapes {
        visit(&shape.shape, shape.clip_rect, &mut out);
    }
    out
}

#[derive(Debug, Serialize)]
pub struct Primitive {
    pub id: String,
    pub kind: &'static str,
    pub rect: [f32; 4],
    pub clip: [f32; 4],
}
pub fn primitives(shapes: &[egui::epaint::ClippedShape], screen: Rect) -> Vec<Primitive> {
    fn visit(shape: &egui::Shape, clip: Rect, out: &mut Vec<Primitive>) {
        if let egui::Shape::Vec(children) = shape {
            for child in children {
                visit(child, clip, out);
            }
            return;
        }
        let rect = shape.visual_bounding_rect().intersect(clip);
        if !rect.is_finite() || !rect.is_positive() {
            return;
        }
        let kind = match shape {
            egui::Shape::Text(_) => "text",
            egui::Shape::Rect(_) => "rect",
            egui::Shape::Circle(_) => "circle",
            egui::Shape::LineSegment { .. } => "line",
            egui::Shape::Path(_) => "path",
            egui::Shape::Mesh(_) => "mesh",
            _ => "other",
        };
        out.push(Primitive {
            id: format!("paint:{}", out.len()),
            kind,
            rect: bounds(rect),
            clip: bounds(clip),
        });
    }
    let mut out = Vec::new();
    for shape in shapes {
        visit(&shape.shape, shape.clip_rect.intersect(screen), &mut out);
    }
    out
}
pub fn interactive(ctx: &egui::Context, screen: Rect) -> Vec<Primitive> {
    ctx.interactive_rects_last_pass()
        .into_iter()
        .map(|r| r.intersect(screen))
        .filter(|r| r.is_positive() && r.is_finite())
        .enumerate()
        .map(|(i, r)| Primitive {
            id: format!("interactive:{i}"),
            kind: "interactive",
            rect: bounds(r),
            clip: bounds(screen),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wholly_vertical_occlusion_is_ignored_only_for_scroll_content() {
        let widget = rect([32., 249., 383., 275.]);
        let inverted = rect([32., 249., 383., 210.]);
        let above = rect([32., 40., 383., 210.]);
        let partial = rect([32., 240., 383., 260.]);
        let horizontal_only = rect([400., 240., 480., 290.]);
        assert!(hidden_by_vertical_scroll(widget, inverted, true));
        assert!(hidden_by_vertical_scroll(widget, above, true));
        assert!(!hidden_by_vertical_scroll(widget, partial, true));
        assert!(!hidden_by_vertical_scroll(widget, horizontal_only, true));
        assert!(!hidden_by_vertical_scroll(widget, inverted, false));
        assert!(!hidden_by_vertical_scroll(widget, above, false));
    }
}
