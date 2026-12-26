//! Фактические hit-области плавающих слоёв редактора. Храним только
//! последнее видимое состояние каждого слоя, без истории вкладок.
use eframe::egui::{Context, Id, Rect};

#[derive(Clone, Copy)]
pub(super) enum Layer {
    Inspection,
    Sticky,
}

#[derive(Clone, Copy)]
struct HitArea {
    owner: Id,
    frame: u64,
    bounds: Rect,
}

impl Layer {
    fn id(self) -> Id {
        Id::unique(match self {
            Self::Inspection => "active-editor-inspection-hit",
            Self::Sticky => "active-editor-sticky-hit",
        })
    }

    pub(super) fn previous(self, ctx: &Context, owner: Id) -> Option<Rect> {
        let hit = ctx.data(|data| data.get_temp::<HitArea>(self.id()))?;
        (hit.owner == owner && ctx.cumulative_frame_nr().saturating_sub(hit.frame) <= 1)
            .then_some(hit.bounds)
    }

    pub(super) fn remember(self, ctx: &Context, owner: Id, bounds: Option<Rect>) {
        let frame = ctx.cumulative_frame_nr();
        ctx.data_mut(|data| {
            if let Some(bounds) = bounds {
                data.insert_temp(
                    self.id(),
                    HitArea {
                        owner,
                        frame,
                        bounds,
                    },
                );
            } else {
                data.remove::<HitArea>(self.id());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{RawInput, pos2, vec2};

    #[test]
    fn overlays_keep_separate_current_frame_bounds_without_cross_file_leaks() {
        let ctx = Context::default();
        let owner = Id::unique("source");
        let other = Id::unique("other");
        let a = Rect::from_min_size(pos2(500., 80.), vec2(70., 26.));
        let b = Rect::from_min_size(pos2(200., 80.), vec2(370., 44.));
        ctx.run_headless_ui(RawInput::default(), |_| {
            Layer::Inspection.remember(&ctx, owner, Some(a));
            Layer::Sticky.remember(&ctx, owner, Some(b));
            assert_eq!(Layer::Inspection.previous(&ctx, owner), Some(a));
            assert_eq!(Layer::Sticky.previous(&ctx, owner), Some(b));
            assert!(Layer::Inspection.previous(&ctx, other).is_none());
        })
        .drop_without_applying_deltas();
        ctx.run_headless_ui(RawInput::default(), |_| {
            assert_eq!(Layer::Sticky.previous(&ctx, owner), Some(b));
            Layer::Sticky.remember(&ctx, owner, None);
            assert!(Layer::Sticky.previous(&ctx, owner).is_none());
            assert_eq!(Layer::Inspection.previous(&ctx, owner), Some(a));
        })
        .drop_without_applying_deltas();
        ctx.run_headless_ui(RawInput::default(), |_| {
            assert!(Layer::Inspection.previous(&ctx, owner).is_none());
        })
        .drop_without_applying_deltas();
    }
}
