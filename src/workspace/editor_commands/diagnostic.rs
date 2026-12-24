//! Выбор следующей опубликованной ошибки только на актуальном анализе.
use crate::workspace::SyntaxAnalysis;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum DiagnosticDirection {
    Next,
    Previous,
}

pub(crate) fn target_byte(
    source: &str,
    analysis: Option<&SyntaxAnalysis>,
    caret: usize,
    direction: DiagnosticDirection,
) -> Option<usize> {
    let offsets = analysis?
        .diagnostics()
        .filter(|diagnostic| diagnostic.kind.is_error())
        .map(|diagnostic| source.floor_char_boundary(diagnostic.range.start.min(source.len())));
    select_offset(offsets, caret, direction)
}

fn select_offset(
    offsets: impl Iterator<Item = usize>,
    caret: usize,
    direction: DiagnosticDirection,
) -> Option<usize> {
    let (mut closest, mut wrap) = (None, None);
    let forward = direction == DiagnosticDirection::Next;
    let choose = |old: Option<usize>, value: usize| {
        Some(old.map_or(value, |old| {
            if forward {
                old.min(value)
            } else {
                old.max(value)
            }
        }))
    };
    for offset in offsets {
        wrap = choose(wrap, offset);
        if (forward && offset > caret) || (!forward && offset < caret) {
            closest = choose(closest, offset);
        }
    }
    closest.or(wrap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closest_strictly_in_direction_with_cyclic_wrap_and_duplicate_offsets() {
        let stops = [19, 3, 10, 10, 0];
        let select = |at, direction| select_offset(stops.into_iter(), at, direction);
        use DiagnosticDirection::*;
        assert_eq!(select(10, Next), Some(19));
        assert_eq!(select(19, Next), Some(0));
        assert_eq!(select(10, Previous), Some(3));
        assert_eq!(select(0, Previous), Some(19));
        assert_eq!(select_offset([10].into_iter(), 10, Next), Some(10));
        assert_eq!(select_offset([10].into_iter(), 10, Previous), Some(10));
        assert_eq!(select_offset([].into_iter(), 10, Next), None);
    }
}
