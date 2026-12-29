//! Высоты строк Plugins: обычная строка или более низкий разделитель.
use super::metrics;
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(super) struct RowLayout {
    len: usize,
    separators: Arc<[usize]>,
}

impl RowLayout {
    pub(super) fn new(len: usize, separators: Arc<[usize]>) -> Self {
        Self { len, separators }
    }

    /// Верхняя граница строки либо конец содержимого при index == len.
    pub(super) fn edge(&self, index: usize) -> f32 {
        let smaller = self.separators.partition_point(|&i| i < index);
        metrics::TREE_VERTICAL_INSET
            + (index - smaller) as f32 * metrics::TREE_ROW_HEIGHT
            + smaller as f32 * metrics::PLUGINS_GROUP_SEPARATOR_HEIGHT
    }

    pub(super) fn visible(&self, top: f32, bottom: f32) -> Range<usize> {
        self.partition(|i| self.edge(i + 1) < top)..self.partition(|i| self.edge(i) <= bottom)
    }

    fn partition(&self, before: impl Fn(usize) -> bool) -> usize {
        let (mut lo, mut hi) = (0, self.len);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if before(mid) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_rows_match_full_layout_at_group_edges_and_end_of_large_tree() {
        let count = 20_000;
        let separators = [1, count - 2];
        let layout = RowLayout::new(count, Arc::from(separators));
        let mut y = metrics::TREE_VERTICAL_INSET;
        let spans: Vec<_> = (0..count)
            .map(|i| {
                let top = y;
                y += if separators.contains(&i) {
                    metrics::PLUGINS_GROUP_SEPARATOR_HEIGHT
                } else {
                    metrics::TREE_ROW_HEIGHT
                };
                (top, y)
            })
            .collect();
        for top in [
            0.,
            spans[0].0,
            spans[1].0 - 0.5,
            spans[1].0,
            spans[1].1,
            y - 70.,
            y,
            y + 1.,
        ] {
            for height in [1., 9., 24., 65.] {
                let bottom = top + height;
                let wanted: Vec<_> = spans
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &(a, b))| (b >= top && a <= bottom).then_some(i))
                    .collect();
                assert_eq!(layout.visible(top, bottom).collect::<Vec<_>>(), wanted);
            }
        }
        assert_eq!(layout.edge(count), y);
    }
}
