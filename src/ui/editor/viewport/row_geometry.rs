//! Vertical coordinates of folded logical rows. Block inlays are not text rows:
//! line numbers, source positions and selections never include their contents.
pub(in crate::ui::editor) enum Geometry {
    Measured {
        heights: Vec<f32>,
        tree: Vec<f32>,
    },
    Above {
        count: usize,
        text: f32,
        inlay: f32,
        anchors: Vec<(usize, usize)>,
    },
}

impl Geometry {
    pub fn measured(count: usize) -> Self {
        Self::Measured {
            heights: vec![0.; count],
            tree: vec![0.; count + 1],
        }
    }

    /// Sparse (visual row, declaration ordinal); callers supply one visible
    /// representative for each annotated row, in increasing document order.
    pub fn above(count: usize, text: f32, inlay: f32, anchors: Vec<(usize, usize)>) -> Self {
        Self::Above {
            count,
            text,
            inlay,
            anchors,
        }
    }

    pub fn set(&mut self, index: usize, height: f32) {
        let Self::Measured { heights, tree } = self else {
            return;
        };
        let delta = height - heights[index];
        if delta.abs() < 0.01 {
            return;
        }
        heights[index] = height;
        let mut i = index + 1;
        while i < tree.len() {
            tree[i] += delta;
            i += i & (!i + 1);
        }
    }

    pub fn count(&self) -> usize {
        match self {
            Self::Measured { heights, .. } => heights.len(),
            Self::Above { count, .. } => *count,
        }
    }

    pub fn anchor(&self, row: usize) -> Option<(usize, f32)> {
        let Self::Above { anchors, inlay, .. } = self else {
            return None;
        };
        let at = anchors.binary_search_by_key(&row, |&(line, _)| line).ok()?;
        Some((anchors[at].1, *inlay))
    }

    /// Start of a group including its preceding non-editable block.
    pub fn top(&self, index: usize) -> f32 {
        let mut i = index.min(self.count());
        match self {
            Self::Above {
                text,
                inlay,
                anchors,
                ..
            } => i as f32 * text + anchors.partition_point(|&(row, _)| row < i) as f32 * inlay,
            Self::Measured { tree, .. } => {
                let mut y = 0.;
                while i > 0 {
                    y += tree[i];
                    i &= i - 1;
                }
                y
            }
        }
    }

    pub fn text_top(&self, row: usize) -> f32 {
        self.top(row) + self.anchor(row).map_or(0., |(_, h)| h)
    }

    pub fn total(&self) -> f32 {
        self.top(self.count())
    }

    pub fn row_at(&self, y: f32) -> usize {
        let mut left = 0;
        let mut right = self.count();
        while left < right {
            let mid = (left + right) / 2;
            if self.top(mid + 1) <= y {
                left = mid + 1;
            } else {
                right = mid;
            }
        }
        left.min(self.count().saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inlays_have_extent_but_never_become_source_rows() {
        let mut g = Geometry::above(4, 20., 16., vec![(0, 0), (2, 7)]);
        assert_eq!(
            (g.anchor(2), g.text_top(2), g.top(2)),
            (Some((7, 16.)), 72., 56.)
        );
        assert_eq!(
            [0., 15., 16., 35., 36., 55., 56., 71., 72., 91., 92., 111.].map(|y| g.row_at(y)),
            [0, 0, 0, 0, 1, 1, 2, 2, 2, 2, 3, 3]
        );
        g.set(2, 20.);
        assert_eq!(g.total(), 112.);
        assert_eq!(g.row_at(999.), 3);
    }
}
