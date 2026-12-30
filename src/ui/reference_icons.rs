//! Альфа-атлас точных 16×16 SVG IntelliJ; никаких SVG-парсеров в рантайме.
use eframe::egui::{
    Color32, ColorImage, Context, Id, Painter, Pos2, Rect, TextureHandle, TextureId,
    TextureOptions, emath::GuiRounding, pos2, vec2,
};

use crate::presentation::Icon;

const EDGE: f32 = 16.;
const ICON_COUNT: usize = 5;
const RASTERS: [(usize, &[u8]); 5] = [
    (
        16,
        include_bytes!("../../assets/editor-menu-icons/atlas-16.alpha"),
    ),
    (
        20,
        include_bytes!("../../assets/editor-menu-icons/atlas-20.alpha"),
    ),
    (
        24,
        include_bytes!("../../assets/editor-menu-icons/atlas-24.alpha"),
    ),
    (
        32,
        include_bytes!("../../assets/editor-menu-icons/atlas-32.alpha"),
    ),
    (
        48,
        include_bytes!("../../assets/editor-menu-icons/atlas-48.alpha"),
    ),
];

// Источники и уведомление об Apache 2.0: assets/editor-menu-icons/README.md.
#[derive(Clone)]
struct Atlas {
    edge: usize,
    texture: TextureHandle,
}

fn raster(pixels_per_point: f32) -> (usize, &'static [u8]) {
    let desired = EDGE * pixels_per_point;
    RASTERS
        .iter()
        .copied()
        .find(|(edge, _)| *edge as f32 >= desired)
        .unwrap_or(RASTERS[RASTERS.len() - 1])
}

fn atlas(ctx: &Context, edge: usize, mask: &[u8]) -> TextureId {
    let key = Id::unique("editor-action-menu-icon-atlas");
    if let Some(cached) = ctx.data(|data| data.get_temp::<Atlas>(key))
        && cached.edge == edge
    {
        return cached.texture.id();
    }
    let stride = edge + 2;
    let pixels = mask
        .iter()
        .map(|&alpha| Color32::from_white_alpha(alpha))
        .collect();
    let texture = ctx.load_texture(
        "editor-menu-icons",
        ColorImage::new([ICON_COUNT * stride, stride], pixels),
        TextureOptions::LINEAR,
    );
    let id = texture.id();
    // Храним только одну плотность для всех пиктограмм и подменю.
    ctx.data_mut(|data| data.insert_temp(key, Atlas { edge, texture }));
    id
}

pub(super) fn paint(painter: &Painter, icon: Icon, center: Pos2, side: f32, tint: Color32) -> bool {
    let index = match icon {
        Icon::Cut => 0,
        Icon::Copy => 1,
        Icon::Paste => 2,
        Icon::ChevronRight => 3,
        Icon::HideToolWindow => 4,
        _ => return false,
    };
    let ctx = painter.ctx();
    let pixels_per_point = ctx.pixels_per_point();
    let (edge, mask) = raster(pixels_per_point);
    let stride = edge + 2;
    let x = index * stride + 1;
    let width = (ICON_COUNT * stride) as f32;
    let height = stride as f32;
    let uv = Rect::from_min_max(
        pos2(x as f32 / width, 1. / height),
        pos2((x + edge) as f32 / width, (edge + 1) as f32 / height),
    );
    let min = (center - vec2(side / 2., side / 2.)).round_to_pixels(pixels_per_point);
    painter.image(
        atlas(ctx, edge, mask),
        Rect::from_min_size(min, vec2(side, side)),
        uv,
        tint,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_masks_have_transparent_gutters_and_cover_reference_dimensions() {
        for (edge, mask) in RASTERS {
            let stride = edge + 2;
            let width = ICON_COUNT * stride;
            assert_eq!(mask.len(), stride * width);
            for i in 0..ICON_COUNT {
                let mut ink = Vec::new();
                for y in 0..stride {
                    for x in 0..stride {
                        if mask[y * width + i * stride + x] != 0 {
                            ink.push((x, y));
                        }
                    }
                }
                assert!(!ink.is_empty());
                assert!(
                    ink.iter()
                        .all(|&(x, y)| x > 0 && x < stride - 1 && y > 0 && y < stride - 1)
                );
                if edge == 16 && i == 2 {
                    let left = ink.iter().map(|p| p.0).min().unwrap();
                    let top = ink.iter().map(|p| p.1).min().unwrap();
                    let right = ink.iter().map(|p| p.0).max().unwrap();
                    let bottom = ink.iter().map(|p| p.1).max().unwrap();
                    assert_eq!((right - left + 1, bottom - top + 1), (12, 14));
                }
            }
        }
        assert_eq!(raster(1.0).0, 16);
        assert_eq!(raster(1.25).0, 20);
        assert_eq!(raster(1.5).0, 24);
        assert_eq!(raster(1.75).0, 32);
        assert_eq!(raster(3.).0, 48);
    }
}
