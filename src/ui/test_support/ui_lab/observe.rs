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
fn record(
    ui: &Ui,
    id: &str,
    rect: Rect,
    enabled: bool,
    focused: bool,
    hovered: bool,
    vertical_scroll: bool,
) {
    ui.ctx().data_mut(|data| {
        if let Some(mut rows) = data.remove_temp::<Vec<Observation>>(memory()) {
            let item = Observation {
                id: id.into(),
                rect: bounds(rect),
                clip: bounds(ui.clip_rect()),
                enabled,
                focused,
                hovered,
                vertical_scroll,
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

#[derive(Debug, Serialize)]
pub struct Text {
    pub text: String,
    pub rect: [f32; 4],
    pub clip: [f32; 4],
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
