use std::ops::Range;

/// Одно непрерывное изменение исходного текста. selection — новый диапазон
/// именно вставленного payload, не перемещённого вместе с ним промежутка.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui::editor) struct DropPlan {
    pub range: Range<usize>,
    pub text: String,
    pub selection: Range<usize>,
}

pub(super) fn drop_plan(
    text: &str,
    range: Range<usize>,
    target: usize,
    copy: bool,
) -> Option<DropPlan> {
    if range.is_empty()
        || range.start > range.end
        || !text.is_char_boundary(range.start)
        || !text.is_char_boundary(range.end)
        || !text.is_char_boundary(target)
        || (range.start..=range.end).contains(&target)
    {
        return None;
    }
    let payload = &text[range.clone()];
    let len = payload.len();
    let (replace, replacement, new_start) = if copy {
        (target..target, payload.to_owned(), target)
    } else if target < range.start {
        (
            target..range.end,
            format!("{payload}{}", &text[target..range.start]),
            target,
        )
    } else {
        (
            range.start..target,
            format!("{}{payload}", &text[range.end..target]),
            target - len,
        )
    };
    Some(DropPlan {
        range: replace,
        text: replacement,
        selection: new_start..new_start + len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn apply(
        source: &str,
        range: Range<usize>,
        target: usize,
        copy: bool,
    ) -> Option<(String, Range<usize>)> {
        let edit = drop_plan(source, range, target, copy)?;
        let mut output = source.to_owned();
        output.replace_range(edit.range, &edit.text);
        Some((output, edit.selection))
    }

    #[test]
    fn moves_both_directions_preserving_utf8_and_selected_payload() {
        let source = "aё🌳бz";
        assert_eq!(
            apply(source, 1..7, source.len(), false),
            Some(("aбzё🌳".into(), 4..10))
        );
        assert_eq!(apply(source, 1..7, 0, false), Some(("ё🌳aбz".into(), 0..6)));
        assert_eq!(
            apply(source, 1..7, source.len(), true),
            Some(("aё🌳бzё🌳".into(), 10..16))
        );
        assert_eq!(
            apply(source, 1..7, 0, true),
            Some(("ё🌳aё🌳бz".into(), 0..6))
        );
    }

    #[test]
    fn own_region_and_non_boundaries_do_not_produce_an_edit() {
        for target in [1, 3, 7, 2, 6, 11] {
            for copy in [true, false] {
                assert!(apply("aё🌳бz", 1..7, target, copy).is_none());
            }
        }
        assert!(apply("abc", 1..1, 3, false).is_none());
        assert!(apply("aё", 1..2, 0, false).is_none());
    }
}
