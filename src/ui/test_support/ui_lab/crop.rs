//! Pixel-exact crop from the already-rendered frame. No second UI implementation.
use super::observe::{self, Observation, Primitive};
use eframe::egui::{Rect, pos2, vec2};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct Crop {
    pub id: String,
    pub logical_rect: [f32; 4],
    pub pixels: [u32; 4],
    pub file: &'static str,
}

pub fn select(
    element: Option<&str>,
    region: Option<[f32; 4]>,
    widgets: &[Observation],
    paint: &[Primitive],
    interactive: &[Primitive],
    screen: Rect,
) -> Result<Option<(String, Rect)>, String> {
    let chosen = match (element, region) {
        (None, None) => return Ok(None),
        (Some(id), None) => {
            let rect = if let Some(row) = widgets.iter().find(|r| r.id == id) {
                observe::rect(row.rect).intersect(observe::rect(row.clip))
            } else if let Some(row) = paint.iter().chain(interactive.iter()).find(|r| r.id == id) {
                observe::rect(row.rect)
            } else {
                return Err(format!("Unknown element {id}; inspect layout.json"));
            };
            (id.to_owned(), rect)
        }
        (None, Some([x, y, w, h]))
            if [x, y, w, h].iter().all(|v| v.is_finite()) && w > 0. && h > 0. =>
        {
            ("region".into(), Rect::from_min_size(pos2(x, y), vec2(w, h)))
        }
        _ => return Err("Use exactly one valid element or positive region".into()),
    };
    let clip = chosen.1.intersect(screen);
    if !clip.is_positive() || !clip.is_finite() {
        return Err("Selected region is not visible".into());
    }
    Ok(Some((chosen.0, clip)))
}
pub fn write(dir: &Path, chosen: (String, Rect), ppp: f32, size: [u32; 2]) -> Result<Crop, String> {
    let (id, rect) = chosen;
    let x = (rect.left() * ppp).floor().clamp(0., size[0] as f32) as u32;
    let y = (rect.top() * ppp).floor().clamp(0., size[1] as f32) as u32;
    let right = (rect.right() * ppp).ceil().clamp(0., size[0] as f32) as u32;
    let bottom = (rect.bottom() * ppp).ceil().clamp(0., size[1] as f32) as u32;
    let w = right.saturating_sub(x);
    let h = bottom.saturating_sub(y);
    if w == 0 || h == 0 {
        return Err("Selected region has no pixels".into());
    }
    let actual = image::open(dir.join("actual.png")).map_err(|e| e.to_string())?;
    if actual.width() != size[0] || actual.height() != size[1] {
        return Err("Snapshot resolution mismatch".into());
    }
    actual
        .crop_imm(x, y, w, h)
        .save(dir.join("component.png"))
        .map_err(|e| e.to_string())?;
    Ok(Crop {
        id,
        logical_rect: observe::bounds(rect),
        pixels: [x, y, w, h],
        file: "component.png",
    })
}
