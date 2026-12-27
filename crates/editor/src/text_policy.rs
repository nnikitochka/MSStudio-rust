//! Shared limits for decoded documents and editor input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextError {
    FileTooLarge,
    InvalidText,
}

/// Small automatic editor/search/analysis limit, independent of explicit full mode.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Upper bound for explicitly admitted full editor documents and durable drafts.
pub const MAX_FULL_EDIT_BYTES: usize = 20 * 1024 * 1024;
/// Validates actual UTF-8 bytes for the independently capped full editor.
pub fn validate_edit_text(text: &str) -> Result<(), TextError> {
    if text.len() > MAX_FULL_EDIT_BYTES {
        return Err(TextError::FileTooLarge);
    }
    if text.chars().any(|ch| {
        ch.is_control() && !matches!(ch, '\t' | '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}')
    }) {
        return Err(TextError::InvalidText);
    }
    Ok(())
}

pub const MAX_EDITOR_LINES: usize = 25_000;
pub const MAX_EDITOR_LINE_COLUMNS: usize = 65_536;

/// Check before the editor allocates its line index. CRLF/BOM are accounted
/// as in the actual decoded editor, not as extra visible characters.
pub fn validate_large_editor_shape(text: &str) -> Result<(), TextError> {
    let source = text.strip_prefix('\u{feff}').unwrap_or(text);
    for (index, line) in source.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if index >= MAX_EDITOR_LINES || line.chars().count() > MAX_EDITOR_LINE_COLUMNS {
            return Err(TextError::FileTooLarge);
        }
    }
    Ok(())
}
