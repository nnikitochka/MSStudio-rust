//! Ограниченное чтение больших текстов. Ни полного буфера, ни записи.
use std::{
    io::{Read, Seek, SeekFrom},
    sync::Arc,
};

use super::{
    MAX_FILE_BYTES, MAX_FULL_EDIT_BYTES, Project, ProjectError, ProjectFileId, ProjectId,
    RootBinding, artifact_stamp::FileStamp, validate_edit_text, validate_text,
};
use crate::project_files::safe_open;

/// Выше этого размера просмотр требует явного согласия, но не запрещён.
pub const LARGE_TEXT_CONFIRM_BYTES: u64 = 32 * 1024 * 1024;
const PAGE_BYTES: usize = 64 * 1024;
// Ограничиваем и число строк: 64 КиБ одних LF не должны создать 65536 galleys.
const PAGE_LINES: usize = 1024;
/// Bounded contiguous in-memory viewport; the scrollbar addresses the
/// whole file, not just this window. One third remains spare for adjacent I/O.
pub const LARGE_WINDOW_BYTES: usize = 24 * 1024;
pub const LARGE_WINDOW_LINES: usize = 384;
pub const LARGE_WINDOW_KEEP_BYTES: usize = 16 * 1024;
pub const LARGE_WINDOW_KEEP_LINES: usize = 256;
pub const MAX_EDITOR_LINES: usize = 25_000;
pub const MAX_EDITOR_LINE_COLUMNS: usize = 65_536;

/// Check before the editor allocates its line index. CRLF/BOM are accounted
/// as in the actual decoded editor, not as extra visible characters.
pub fn validate_large_editor_shape(text: &str) -> Result<(), ProjectError> {
    let source = text.strip_prefix('\u{feff}').unwrap_or(text);
    for (index, line) in source.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if index >= MAX_EDITOR_LINES || line.chars().count() > MAX_EDITOR_LINE_COLUMNS {
            return Err(ProjectError::FileTooLarge);
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LargeText {
    project: ProjectId,
    binding: RootBinding,
    source: ProjectFileId,
    stamp: FileStamp,
}

impl LargeText {
    pub fn project(&self) -> ProjectId {
        self.project
    }
    pub fn source(&self) -> &ProjectFileId {
        &self.source
    }
    pub fn size(&self) -> u64 {
        self.stamp.len()
    }
    pub fn needs_confirmation(&self) -> bool {
        self.size() > LARGE_TEXT_CONFIRM_BYTES
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LargePagePosition {
    From(u64),
    Before(u64),
    Around(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LargeWindowPosition {
    /// Inclusive absolute byte seek; total denotes true EOF.
    Seek(u64),
    /// Preserve this canonical interval and extend one side. The UI supplies
    /// its real visible/selected range from the previous verified window.
    Shift {
        anchor: u64,
        keep_start: u64,
        keep_end: u64,
        forward: bool,
    },
}

#[derive(Clone, Debug)]
pub struct LargeTextPage {
    pub offset: u64,
    pub end: u64,
    pub total: u64,
    pub text: Arc<str>,
    pub anchor: u64,
    pub seek: bool,
}

impl Project {
    /// Только открытый обычный файл в зарегистрированной сборке.
    /// Доказательство относится к конкретному исходнику, а не только размеру.
    pub fn inspect_large_text(&self, source: &ProjectFileId) -> Result<LargeText, ProjectError> {
        let root = self.edit_root(source)?;
        let file = safe_open::open_regular_file(root, source.relative_path())?;
        let stamp = FileStamp::for_file(&file)?;
        if stamp.len() <= MAX_FILE_BYTES {
            return Err(ProjectError::SaveConflict);
        }
        Ok(LargeText {
            project: self.id(),
            binding: self.root(&source.root_id())?.binding(),
            source: source.clone(),
            stamp,
        })
    }

    /// Full text only for explicit full-mode consent or an already existing
    /// recovery record. General search still uses read_text (1 MiB).
    pub fn read_editor_text(&self, source: &ProjectFileId) -> Result<String, ProjectError> {
        self.read_editor_text_checked(source, None)
    }

    pub fn read_full_large_text(&self, handle: &LargeText) -> Result<String, ProjectError> {
        if self.id() != handle.project {
            return Err(ProjectError::RootBindingChanged);
        }
        self.check_binding(&handle.binding)?;
        let text = self.read_editor_text_checked(&handle.source, Some(&handle.stamp))?;
        validate_large_editor_shape(&text)?;
        Ok(text)
    }

    fn read_editor_text_checked(
        &self,
        source: &ProjectFileId,
        expected: Option<&FileStamp>,
    ) -> Result<String, ProjectError> {
        let root = self.edit_root(source)?;
        let open = || safe_open::open_regular_file(root, source.relative_path());
        let mut file = open()?;
        let stamp = FileStamp::for_file(&file)?;
        if expected.is_some_and(|expected| *expected != stamp) {
            return Err(ProjectError::SaveConflict);
        }
        if stamp.len() > MAX_FULL_EDIT_BYTES as u64 {
            return Err(ProjectError::FileTooLarge);
        }
        let mut bytes = vec![0; stamp.len() as usize];
        file.read_exact(&mut bytes)?;
        let mut tail = [0u8; 1];
        if file.read(&mut tail)? != 0
            || FileStamp::for_file(&file)? != stamp
            || FileStamp::for_file(&open()?)? != stamp
        {
            return Err(ProjectError::SaveConflict);
        }
        let text = String::from_utf8(bytes).map_err(|_| ProjectError::InvalidText)?;
        validate_edit_text(&text)?;
        Ok(text)
    }

    /// One passive worker operation, exact verified contiguous raw bytes.
    /// No complete scan, no page index, no text separators inserted.
    pub fn read_large_text_window(
        &self,
        handle: &LargeText,
        position: LargeWindowPosition,
    ) -> Result<LargeTextPage, ProjectError> {
        if self.id() != handle.project {
            return Err(ProjectError::RootBindingChanged);
        }
        self.check_binding(&handle.binding)?;
        let root = self.edit_root(&handle.source)?;
        let open = || safe_open::open_regular_file(root, handle.source.relative_path());
        let mut file = open()?;
        if FileStamp::for_file(&file)? != handle.stamp {
            return Err(ProjectError::SaveConflict);
        }
        let total = handle.size();
        let raw = read_raw_window(
            total,
            position,
            |bytes, offset| {
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(bytes)?;
                Ok(())
            },
            true,
        )?;
        if FileStamp::for_file(&file)? != handle.stamp
            || FileStamp::for_file(&open()?)? != handle.stamp
        {
            return Err(ProjectError::SaveConflict);
        }
        let text = String::from_utf8(raw.bytes).map_err(|_| ProjectError::InvalidText)?;
        Ok(LargeTextPage {
            offset: raw.offset,
            end: raw.end,
            total,
            text: Arc::from(text),
            anchor: raw.anchor,
            seek: raw.seek,
        })
    }

    /// Повторная проверка привязки и точного штампа перед/после каждой страницы.
    /// Рабочий поток читает не более PAGE_BYTES + 8, даже для огромного файла.
    pub fn read_large_text_page(
        &self,
        handle: &LargeText,
        position: LargePagePosition,
    ) -> Result<LargeTextPage, ProjectError> {
        if self.id() != handle.project {
            return Err(ProjectError::RootBindingChanged);
        }
        self.check_binding(&handle.binding)?;
        let root = self.edit_root(&handle.source)?;
        let open = || safe_open::open_regular_file(root, handle.source.relative_path());
        let mut file = open()?;
        if FileStamp::for_file(&file)? != handle.stamp {
            return Err(ProjectError::SaveConflict);
        }
        let total = handle.size();
        let backward = matches!(position, LargePagePosition::Before(_));
        let (start, end) = match position {
            LargePagePosition::From(start) | LargePagePosition::Around(start) if start < total => {
                (start, start.saturating_add(PAGE_BYTES as u64).min(total))
            }
            LargePagePosition::Before(end) if end > 0 && end <= total => {
                (end.saturating_sub(PAGE_BYTES as u64), end)
            }
            _ => return Err(ProjectError::InvalidFilePath),
        };
        // Three look-behind bytes detect UTF-8/CRLF boundaries; up to four
        // look-ahead bytes allow a cut between complete UTF-8 scalars.
        let read_start = start.saturating_sub(3);
        let read_end = end.saturating_add(4).min(total);
        let mut bytes = vec![0; (read_end - read_start) as usize];
        file.seek(SeekFrom::Start(read_start))?;
        file.read_exact(&mut bytes)?;
        let mut a = (start - read_start) as usize;
        let mut b = (end - read_start) as usize;
        if backward {
            // Previous page ends exactly at the following page's start.
            // Align the arbitrary start to a whole scalar/CRLF boundary.
            a = boundary_before(&bytes, a)?;
            let mut lines = 0;
            for (index, &byte) in bytes.iter().enumerate().take(b).skip(a).rev() {
                if byte == b'\n' {
                    lines += 1;
                    if lines > PAGE_LINES {
                        a = index + 1;
                        break;
                    }
                }
            }
        } else {
            // Next uses an exact boundary from the preceding page.
            // For an arbitrary offset, align to the complete preceding scalar.
            if matches!(position, LargePagePosition::Around(_)) {
                a = boundary_before(&bytes, a)?;
            }
            let mut lines = 0;
            for (index, &byte) in bytes.iter().enumerate().take(b).skip(a) {
                if byte == b'\n' {
                    lines += 1;
                    if lines == PAGE_LINES {
                        b = index + 1;
                        break;
                    }
                }
            }
            if b == (end - read_start) as usize && end < total {
                // Retreat at most 3 UTF-8 continuation bytes (invalid UTF-8
                // remains an error), and never split CRLF.
                b = boundary_before(&bytes, b)?;
            }
        }
        if a >= b {
            return Err(ProjectError::InvalidText);
        }
        let text = std::str::from_utf8(&bytes[a..b]).map_err(|_| ProjectError::InvalidText)?;
        validate_text(text)?;
        // Compare both the actual reader and a freshly rooted name. A changed
        // file never silently inherits consent for the previous size/stamp.
        if FileStamp::for_file(&file)? != handle.stamp
            || FileStamp::for_file(&open()?)? != handle.stamp
        {
            return Err(ProjectError::SaveConflict);
        }
        Ok(LargeTextPage {
            offset: read_start + a as u64,
            end: read_start + b as u64,
            total,
            text: Arc::from(text),
            anchor: read_start + a as u64,
            seek: true,
        })
    }
}

/// Shared byte/line-bounded planner. Each strict span is validated before
/// trimming, exactly as the previous ordinary economic reader. Logs opt into
/// tolerant invalid-byte boundaries while valid UTF-8/CRLF remain atomic.
pub(super) struct RawWindow {
    pub offset: u64,
    pub end: u64,
    pub anchor: u64,
    pub seek: bool,
    pub bytes: Vec<u8>,
}
pub(super) fn read_raw_window(
    total: u64,
    position: LargeWindowPosition,
    mut read: impl FnMut(&mut [u8], u64) -> Result<(), ProjectError>,
    strict: bool,
) -> Result<RawWindow, ProjectError> {
    let (anchor, seek, mut keep, forward) = match position {
        LargeWindowPosition::Seek(byte) if byte <= total => {
            let anchor = align_raw(&mut read, total, byte, false, strict)?;
            let keep = if anchor == 0 || anchor == total {
                Span::empty(anchor)
            } else {
                span_before(
                    &mut read,
                    total,
                    anchor,
                    LARGE_WINDOW_BYTES / 3,
                    LARGE_WINDOW_LINES / 3,
                    strict,
                )?
            };
            (anchor, true, keep, anchor != total)
        }
        LargeWindowPosition::Shift {
            anchor,
            keep_start,
            keep_end,
            forward,
        } if keep_start <= anchor
            && anchor <= keep_end
            && keep_end <= total
            && keep_end - keep_start <= LARGE_WINDOW_KEEP_BYTES as u64 =>
        {
            let a = align_raw(&mut read, total, keep_start, false, strict)?;
            let b = align_raw(&mut read, total, keep_end, true, strict)?;
            let anchor = align_raw(&mut read, total, anchor, false, strict)?;
            let keep = read_exact_span(&mut read, a, b, strict)?;
            if keep.lines > LARGE_WINDOW_KEEP_LINES + 1
                || keep.bytes.len() > LARGE_WINDOW_KEEP_BYTES + 8
            {
                return Err(ProjectError::FileTooLarge);
            }
            (anchor, false, keep, forward)
        }
        _ => return Err(ProjectError::InvalidFilePath),
    };
    // The preferred side always consumes available budget first, while
    // a real BOF/EOF may leave room on the other side. Exact adjacency
    // means a split long logical line rejoins without a synthetic LF.
    let (mut front, mut back) = (Span::empty(keep.start), Span::empty(keep.end));
    let remaining = |bytes: usize, lines: usize| {
        (
            LARGE_WINDOW_BYTES.saturating_sub(bytes),
            LARGE_WINDOW_LINES.saturating_sub(lines),
        )
    };
    for side in [forward, !forward] {
        let (bytes, lines) = remaining(
            front.bytes.len() + keep.bytes.len() + back.bytes.len(),
            front.lines + keep.lines + back.lines,
        );
        if side {
            back = span_after(&mut read, total, keep.end, bytes, lines, strict)?;
        } else {
            front = span_before(&mut read, total, keep.start, bytes, lines, strict)?;
        }
    }
    if strict && front.bytes.is_empty() && keep.bytes.is_empty() && back.bytes.is_empty() {
        return Err(ProjectError::InvalidText);
    }
    let offset = front.start;
    let end = back.end;
    let mut bytes = std::mem::take(&mut front.bytes);
    bytes.reserve_exact(keep.bytes.len() + back.bytes.len());
    bytes.extend(std::mem::take(&mut keep.bytes));
    bytes.extend(back.bytes);
    debug_assert_eq!(end - offset, bytes.len() as u64);
    debug_assert!(bytes.len() <= LARGE_WINDOW_BYTES);
    Ok(RawWindow {
        offset,
        end,
        anchor,
        seek,
        bytes,
    })
}

/// Small worker-only span. Byte offsets are never inferred from lines or
/// a rounded scroll position.
struct Span {
    start: u64,
    end: u64,
    bytes: Vec<u8>,
    lines: usize,
}

impl Span {
    fn empty(at: u64) -> Self {
        Self {
            start: at,
            end: at,
            bytes: Vec::new(),
            lines: 0,
        }
    }
}

fn read_exact_span(
    read: &mut impl FnMut(&mut [u8], u64) -> Result<(), ProjectError>,
    start: u64,
    end: u64,
    strict: bool,
) -> Result<Span, ProjectError> {
    let len = usize::try_from(end - start).map_err(|_| ProjectError::FileTooLarge)?;
    if len > LARGE_WINDOW_BYTES {
        return Err(ProjectError::FileTooLarge);
    }
    let mut bytes = vec![0; len];
    read(&mut bytes, start)?;
    if strict {
        validate_text(std::str::from_utf8(&bytes).map_err(|_| ProjectError::InvalidText)?)?;
    }
    let lines = bytes.iter().filter(|&&b| b == b'\n').count();
    Ok(Span {
        start,
        end,
        bytes,
        lines,
    })
}

/// Read only neighbouring bytes to align an arbitrary seek, not the
/// preceding logical line. Inclusive EOF remains exact.
pub(super) fn align_raw(
    read: &mut impl FnMut(&mut [u8], u64) -> Result<(), ProjectError>,
    total: u64,
    at: u64,
    after: bool,
    strict: bool,
) -> Result<u64, ProjectError> {
    if at == 0 || at == total {
        return Ok(at);
    }
    let start = at.saturating_sub(3);
    let end = at.saturating_add(4).min(total);
    let mut bytes = [0; 7];
    let bytes = &mut bytes[..(end - start) as usize];
    read(bytes, start)?;
    let index = (at - start) as usize;
    let aligned = match boundary_before(bytes, index) {
        Ok(v) => v,
        Err(e) if strict => return Err(e),
        Err(_) => index,
    };
    if !after || aligned == index {
        return Ok(start + aligned as u64);
    }
    // Boundary after a CRLF interior or a complete UTF8 scalar.
    let advance = if bytes[aligned] == b'\r' && bytes.get(aligned + 1) == Some(&b'\n') {
        2
    } else {
        let tail = &bytes[aligned..];
        (1..=4.min(tail.len()))
            .find(|&n| std::str::from_utf8(&tail[..n]).is_ok_and(|s| s.chars().count() == 1))
            .ok_or(ProjectError::InvalidText)?
    };
    Ok(start + (aligned + advance) as u64)
}

fn span_after(
    read: &mut impl FnMut(&mut [u8], u64) -> Result<(), ProjectError>,
    total: u64,
    from: u64,
    budget: usize,
    line_budget: usize,
    strict: bool,
) -> Result<Span, ProjectError> {
    if from == total || budget == 0 || line_budget == 0 {
        return Ok(Span::empty(from));
    }
    let end = align_raw(
        read,
        total,
        from.saturating_add(budget as u64).min(total),
        false,
        strict,
    )?
    .max(from);
    let mut span = read_exact_span(read, from, end, strict)?;
    let cutoff = span
        .bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .nth(line_budget - 1)
        .map(|(i, _)| i + 1);
    // Prefer a real line boundary within IDEA's 1000 byte border shift.
    let border = if end < total {
        span.bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map(|i| i + 1)
            .filter(|i| span.bytes.len() - i <= 1000)
    } else {
        None
    };
    if let Some(cut) = cutoff.or(border) {
        span.bytes.truncate(cut);
        span.end = from + cut as u64;
        span.lines = span.bytes.iter().filter(|&&b| b == b'\n').count();
    }
    Ok(span)
}

fn span_before(
    read: &mut impl FnMut(&mut [u8], u64) -> Result<(), ProjectError>,
    total: u64,
    until: u64,
    budget: usize,
    line_budget: usize,
    strict: bool,
) -> Result<Span, ProjectError> {
    if until == 0 || budget == 0 || line_budget == 0 {
        return Ok(Span::empty(until));
    }
    let start = align_raw(
        read,
        total,
        until.saturating_sub(budget as u64),
        true,
        strict,
    )?
    .min(until);
    let mut span = read_exact_span(read, start, until, strict)?;
    let cutoff = span
        .bytes
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, b)| **b == b'\n')
        .nth(line_budget)
        .map(|(i, _)| i + 1);
    let border = if start > 0 {
        span.bytes
            .iter()
            .position(|&b| b == b'\n')
            .map(|i| i + 1)
            .filter(|i| *i <= 1000 && *i < span.bytes.len())
    } else {
        None
    };
    if let Some(cut) = cutoff.or(border) {
        span.bytes.drain(..cut);
        span.start += cut as u64;
        span.lines = span.bytes.iter().filter(|&&b| b == b'\n').count();
    }
    Ok(span)
}

fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

fn boundary_before(bytes: &[u8], at: usize) -> Result<usize, ProjectError> {
    if at == 0 || at == bytes.len() {
        return Ok(at);
    }
    if bytes[at - 1] == b'\r' && bytes[at] == b'\n' {
        return Ok(at - 1);
    }
    if !is_continuation(bytes[at]) {
        return Ok(at);
    }
    for start in at.saturating_sub(3)..at {
        for end in at + 1..=bytes.len().min(start + 4) {
            if std::str::from_utf8(&bytes[start..end]).is_ok_and(|s| s.chars().count() == 1) {
                return Ok(start);
            }
        }
    }
    Err(ProjectError::InvalidText)
}

#[cfg(test)]
mod tests {
    use super::super::tests::TestArea;
    use super::*;
    use std::fs;

    #[test]
    fn continuous_window_preserves_exact_unicode_crlf_and_long_line_overlap() {
        let area = TestArea::new();
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let root = area.dir("root");
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let id = ProjectFileId::new(project.roots()[0].id(), "config.txt".into());
        let target = root.join("config.txt");
        let text = format!(
            "{}{}{}",
            "я🚀\r\n".repeat(80_000),
            "Ж𐐷".repeat(200_000),
            "\r\nпоследняя"
        );
        fs::write(&target, &text).unwrap();
        let handle = project.inspect_large_text(&id).unwrap();
        let check = |page: &LargeTextPage| {
            assert!(page.text.len() <= LARGE_WINDOW_BYTES);
            assert!(page.text.bytes().filter(|&b| b == b'\n').count() <= LARGE_WINDOW_LINES);
            assert_eq!(&*page.text, &text[page.offset as usize..page.end as usize]);
            assert!((page.offset..=page.end).contains(&page.anchor));
            assert!(text.is_char_boundary(page.anchor as usize));
            for at in [page.offset, page.end, page.anchor] {
                assert!(
                    !(at > 0
                        && at < page.total
                        && text.as_bytes()[(at - 1) as usize] == b'\r'
                        && text.as_bytes()[at as usize] == b'\n')
                );
            }
        };
        let mut page = project
            .read_large_text_window(&handle, LargeWindowPosition::Seek(0))
            .unwrap();
        check(&page);
        assert_eq!(page.offset, 0);
        // Traverse many dense-line boundaries without a fabricated newline.
        for _ in 0..24 {
            let from = page.end - 8;
            let next = project
                .read_large_text_window(
                    &handle,
                    LargeWindowPosition::Shift {
                        anchor: from,
                        keep_start: from,
                        keep_end: page.end,
                        forward: true,
                    },
                )
                .unwrap();
            check(&next);
            assert!(!next.seek && next.end > page.end && next.offset <= from);
            page = next;
        }
        // Arbitrary seek into a wide UTF-8 scalar on a huge unbroken line.
        let seek = (text.find('Ж').unwrap() + 1) as u64;
        let near = project
            .read_large_text_window(&handle, LargeWindowPosition::Seek(seek))
            .unwrap();
        check(&near);
        assert_eq!(near.anchor, seek - 1);
        let end = project
            .read_large_text_window(&handle, LargeWindowPosition::Seek(handle.size()))
            .unwrap();
        check(&end);
        assert_eq!(end.end, handle.size());
        assert_eq!(end.anchor, end.total);
        let prev = project
            .read_large_text_window(
                &handle,
                LargeWindowPosition::Shift {
                    anchor: end.offset,
                    keep_start: end.offset,
                    keep_end: end.offset + 6,
                    forward: false,
                },
            )
            .unwrap();
        check(&prev);
        assert!(prev.offset < end.offset && prev.end >= end.offset + 6);
        fs::write(&target, "changed").unwrap();
        assert_eq!(
            project
                .read_large_text_window(&handle, LargeWindowPosition::Seek(0))
                .unwrap_err(),
            ProjectError::SaveConflict
        );
    }

    #[test]
    fn large_pages_cover_exact_utf8_crlf_and_reject_changed_stamps() {
        let area = TestArea::new();
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let root = area.dir("root");
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let id = ProjectFileId::new(project.roots()[0].id(), "config.txt".into());
        let target = root.join("config.txt");
        let text = format!("{}\r\n{}", "я🚀\r\n".repeat(140_000), "tail");
        fs::write(&target, &text).unwrap();
        assert_eq!(project.read_text(&id), Err(ProjectError::FileTooLarge));
        let handle = project.inspect_large_text(&id).unwrap();
        assert!(!handle.needs_confirmation());
        let mut from = 0;
        let mut rebuilt = String::new();
        let mut prior = None;
        while from < handle.size() {
            let page = project
                .read_large_text_page(&handle, LargePagePosition::From(from))
                .unwrap();
            assert_eq!(page.offset, from);
            assert!(page.end > from && page.text.len() <= PAGE_BYTES);
            assert!(page.text.bytes().filter(|&b| b == b'\n').count() <= PAGE_LINES);
            assert!(!page.text.ends_with('\r'));
            if let Some(previous) = prior {
                let back = project
                    .read_large_text_page(&handle, LargePagePosition::Before(from))
                    .unwrap();
                assert_eq!(back.end, from);
                assert!(back.offset < from && previous < from);
                assert_eq!(&*back.text, &text[back.offset as usize..from as usize]);
            }
            prior = Some(from);
            from = page.end;
            rebuilt.push_str(&page.text);
        }
        assert_eq!(rebuilt, text);
        let last = project
            .read_large_text_page(&handle, LargePagePosition::Before(handle.size()))
            .unwrap();
        assert!(last.text.ends_with("tail"));
        let around = project
            .read_large_text_page(&handle, LargePagePosition::Around(1))
            .unwrap();
        assert_eq!(around.offset, 0);
        fs::write(&target, "replaced").unwrap();
        assert!(matches!(
            project.read_large_text_page(&handle, LargePagePosition::From(0)),
            Err(ProjectError::SaveConflict)
        ));
    }

    #[test]
    fn soft_warning_never_allocates_the_declared_file_size() {
        let area = TestArea::new();
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let root = area.dir("root");
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let id = ProjectFileId::new(project.roots()[0].id(), "huge.txt".into());
        let file = fs::File::create(root.join("huge.txt")).unwrap();
        file.set_len(LARGE_TEXT_CONFIRM_BYTES).unwrap();
        assert!(
            !project
                .inspect_large_text(&id)
                .unwrap()
                .needs_confirmation()
        );
        file.set_len(LARGE_TEXT_CONFIRM_BYTES + 1).unwrap();
        let handle = project.inspect_large_text(&id).unwrap();
        assert!(handle.needs_confirmation());
        assert_eq!(
            project.read_full_large_text(&handle),
            Err(ProjectError::FileTooLarge)
        );
        assert!(matches!(
            project.read_large_text_page(&handle, LargePagePosition::From(0)),
            Err(ProjectError::InvalidText)
        ));
    }
}
