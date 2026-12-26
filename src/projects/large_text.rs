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

#[derive(Clone, Debug)]
pub struct LargeTextPage {
    pub offset: u64,
    pub end: u64,
    pub total: u64,
    pub text: Arc<str>,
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
        })
    }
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
