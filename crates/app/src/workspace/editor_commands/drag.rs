//! Общие байтовые границы текстового DnD для обоих редакторов.
use std::ops::Range;

use crate::domain::editor_engine::{EditError, Selection};

pub(crate) fn destination_selection(
    text: &str,
    source: Range<usize>,
    target: usize,
    copy: bool,
) -> Result<Option<Selection>, EditError> {
    text.get(source.clone()).ok_or(EditError::InvalidBoundary)?;
    if !text.is_char_boundary(target) {
        return Err(EditError::InvalidBoundary);
    }
    if source.is_empty() || (source.start..=source.end).contains(&target) {
        return Ok(None);
    }
    let head = if !copy && target > source.end {
        target - source.len()
    } else {
        target
    };
    Ok(Some(Selection {
        anchor: head + source.len(),
        head,
    }))
}
