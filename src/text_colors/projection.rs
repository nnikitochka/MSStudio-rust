//! Sparse exact offsets for display transformations. Ordinary equal bytes are
//! implicit; only removed/replaced source atoms are recorded. No dense map.
use std::{borrow::Cow, ops::Range};

#[derive(Clone, Copy, Debug)]
pub(super) struct Edit {
    source_start: u32,
    source_end: u32,
    visible_start: u32,
    visible_end: u32,
    /// A lossily decoded run has one replacement scalar per invalid byte.
    invalid_bytes: bool,
}

/// Canonical boundary projection (byte coordinates, not codepoints). Interior
/// transformed positions map to their atom's start; removed runs choose the
/// source boundary after the run on reverse lookup. EOF is exact.
#[derive(Clone, Debug)]
pub struct ByteProjection {
    source_len: usize,
    visible_len: usize,
    edits: Vec<Edit>,
}
impl ByteProjection {
    pub(super) fn new(source_len: usize, visible_len: usize, edits: Vec<Edit>) -> Self {
        Self {
            source_len,
            visible_len,
            edits,
        }
    }
    pub fn identity(len: usize) -> Self {
        Self::new(len, len, Vec::new())
    }
    pub fn is_identity_in(&self, range: Range<usize>) -> bool {
        let i = self
            .edits
            .partition_point(|e| e.source_end as usize <= range.start);
        self.edits
            .get(i)
            .is_none_or(|e| e.source_start as usize >= range.end)
    }
    pub fn visible_at(&self, source: usize) -> usize {
        let source = source.min(self.source_len);
        let i = self
            .edits
            .partition_point(|e| e.source_end as usize <= source);
        if let Some(e) = self
            .edits
            .get(i)
            .filter(|e| e.source_start as usize <= source)
        {
            return e.visible_start as usize
                + if e.invalid_bytes {
                    (source - e.source_start as usize) * 3
                } else {
                    0
                };
        }
        i.checked_sub(1)
            .map_or(source, |i| {
                let e = self.edits[i];
                e.visible_end as usize + source - e.source_end as usize
            })
            .min(self.visible_len)
    }
    pub fn source_at(&self, visible: usize) -> usize {
        let visible = visible.min(self.visible_len);
        let i = self
            .edits
            .partition_point(|e| e.visible_end as usize <= visible);
        if let Some(e) = self
            .edits
            .get(i)
            .filter(|e| e.visible_start as usize <= visible)
        {
            return e.source_start as usize
                + if e.invalid_bytes {
                    (visible - e.visible_start as usize) / 3
                } else {
                    0
                };
        }
        i.checked_sub(1)
            .map_or(visible, |i| {
                let e = self.edits[i];
                e.source_end as usize + visible - e.visible_end as usize
            })
            .min(self.source_len)
    }
}

pub(super) fn record(
    edits: &mut Vec<Edit>,
    source: Range<usize>,
    visible: Range<usize>,
    invalid_bytes: bool,
) {
    let (Ok(source_start), Ok(source_end), Ok(visible_start), Ok(visible_end)) = (
        u32::try_from(source.start),
        u32::try_from(source.end),
        u32::try_from(visible.start),
        u32::try_from(visible.end),
    ) else {
        unreachable!("bounded log projection")
    };
    if let Some(last) = edits.last_mut()
        && last.source_end == source_start
        && last.visible_end == visible_start
        && ((invalid_bytes && last.invalid_bytes)
            || (!invalid_bytes
                && !last.invalid_bytes
                && last.visible_start == last.visible_end
                && visible_start == visible_end))
    {
        last.source_end = source_end;
        last.visible_end = visible_end;
    } else {
        edits.push(Edit {
            source_start,
            source_end,
            visible_start,
            visible_end,
            invalid_bytes,
        });
    }
}

/// Valid UTF-8 borrows unchanged. Each malformed byte has an individual
/// stable U+FFFD atom across arbitrary rolling-window boundaries; adjacent
/// invalid bytes are one compact stride run, not a per-byte map.
pub fn decode_log_bytes(raw: &[u8]) -> (Cow<'_, str>, ByteProjection, bool) {
    if let Ok(valid) = std::str::from_utf8(raw) {
        return (
            Cow::Borrowed(valid),
            ByteProjection::identity(raw.len()),
            false,
        );
    }
    let mut at = 0;
    let mut output = String::with_capacity(raw.len());
    let mut edits = Vec::new();
    while at < raw.len() {
        match std::str::from_utf8(&raw[at..]) {
            Ok(valid) => {
                output.push_str(valid);
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                output.push_str(std::str::from_utf8(&raw[at..at + valid]).expect("valid prefix"));
                at += valid;
                let count = e.error_len().unwrap_or(raw.len() - at);
                let start = output.len();
                for _ in 0..count {
                    output.push('\u{fffd}');
                }
                record(&mut edits, at..at + count, start..output.len(), true);
                at += count;
            }
        }
    }
    let map = ByteProjection::new(raw.len(), output.len(), edits);
    (Cow::Owned(output), map, true)
}
