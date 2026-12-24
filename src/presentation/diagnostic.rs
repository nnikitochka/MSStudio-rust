//! Переход по результатам проверки текущего снимка без повторного анализа.
use super::{DiagnosticDirection, FocusTarget, Presentation};
use crate::workspace::{FileId, PreviewText};

impl Presentation {
    pub(super) fn jump_diagnostic(&mut self, file: FileId, direction: DiagnosticDirection) -> bool {
        if self.workspace.active_file() != Some(file)
            || self.project_busy()
            || self.project_is_modal()
            || self.show_menu
            || self.search.is_some()
            || self.switcher.is_some()
        {
            return false;
        }
        let Some(document) = self.workspace.document(file) else {
            return false;
        };
        let Some((line, column)) = target(&document, self.workspace.caret(file), direction) else {
            return false;
        };
        self.set_focus(FocusTarget::Editor);
        self.jump_to_caret(file, line, column);
        true
    }
}

fn target(
    document: &PreviewText,
    (line, column): (usize, usize),
    direction: DiagnosticDirection,
) -> Option<(usize, usize)> {
    // Проекция предыдущей подсветки не гарантирует, что ошибка ещё существует.
    let line = line.saturating_sub(1).min(document.line_count() - 1);
    let source = document.line_range(line);
    let caret = document.text[source.clone()]
        .char_indices()
        .nth(column.saturating_sub(1))
        .map_or(source.end, |(byte, _)| source.start + byte);
    target_byte(document, caret, direction).map(|byte| document.line_column(byte))
}

pub(crate) fn target_byte(
    document: &PreviewText,
    caret: usize,
    direction: DiagnosticDirection,
) -> Option<usize> {
    let offsets = document
        .analysis()?
        .diagnostics()
        .filter(|diagnostic| diagnostic.kind.is_error())
        .map(|diagnostic| {
            document
                .text
                .floor_char_boundary(diagnostic.range.start.min(document.text.len()))
        });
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
    use std::{path::Path, sync::Arc, time::Instant};

    use msstudio::projects::ProjectError;

    use super::*;
    use crate::{
        presentation::{Action, Effect},
        workspace::LoadedDocument,
    };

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

    #[test]
    fn active_read_only_text_can_cycle_and_preserves_bytes_and_save_state() {
        let mut state = Presentation::default();
        let file = FileId::ServerProperties;
        let path = Path::new("probe.properties");
        let text = concat!("имя = \\u1X00\n", "б = \\u00ZZ\n");
        assert!(state.workspace.insert_loaded(
            file,
            LoadedDocument::new(text.into(), Err(ProjectError::RecoveryConflict), path,)
        ));
        let old = state.workspace.document(file).unwrap().text;
        assert!(!state.workspace.can_edit(file));
        assert_eq!(
            state.dispatch(Action::NavigateDiagnostic(file, DiagnosticDirection::Next)),
            Effect::Changed
        );
        let first = state.workspace.caret(file);
        assert_eq!(first, (1, 7));
        assert!(state.model().editor.document.unwrap().reveal_caret);
        assert_eq!(
            state.dispatch(Action::NavigateDiagnostic(file, DiagnosticDirection::Next)),
            Effect::Changed
        );
        // Properties намеренно сообщает только первую ошибку. Повторный
        // переход не превращает лексическую подсветку во вторую диагностику.
        assert_eq!(state.workspace.caret(file), first);
        assert_eq!(
            state.dispatch(Action::NavigateDiagnostic(
                file,
                DiagnosticDirection::Previous
            )),
            Effect::Changed
        );
        assert_eq!(state.workspace.caret(file), first);
        assert!(Arc::ptr_eq(
            &old,
            &state.workspace.document(file).unwrap().text
        ));
        assert!(state.next_save(Instant::now(), true).0.is_none());

        state.workspace.open(FileId::Plugin);
        assert_eq!(
            state.dispatch(Action::NavigateDiagnostic(file, DiagnosticDirection::Next)),
            Effect::None
        );
        assert_eq!(state.workspace.active_file(), Some(FileId::Plugin));
    }

    #[test]
    fn projected_or_clean_snapshots_are_not_diagnostic_sources() {
        let path = Path::new("probe.yml");
        let broken = PreviewText::for_path("k: *missing\n".into(), path);
        assert!(target(&broken, (1, 1), DiagnosticDirection::Next).is_some());
        let projected = broken.edited(Arc::from("other: new\n"));
        assert!(projected.highlight_analysis().is_some() && projected.analysis().is_none());
        assert_eq!(target(&projected, (1, 1), DiagnosticDirection::Next), None);
        let clean = PreviewText::for_path("k: valid\n".into(), path);
        assert_eq!(target(&clean, (1, 1), DiagnosticDirection::Previous), None);
    }

    #[test]
    fn current_error_spans_are_used_for_each_supported_format() {
        for (file, source) in [
            ("s.yml", "ключ: *missing\n"),
            ("s.toml", "title = ["),
            ("s.json", "{\"key\": "),
            ("s.conf", "ключ = ["),
            ("s.properties", "имя=\\uXYZQ\n"),
        ] {
            let document = PreviewText::for_path(source.into(), Path::new(file));
            let diagnostic = document
                .analysis()
                .unwrap()
                .diagnostics()
                .find(|diagnostic| diagnostic.kind.is_error())
                .unwrap_or_else(|| panic!("no actual parser error from {file}"));
            let byte = diagnostic.range.start;
            assert_eq!(
                target_byte(&document, 0, DiagnosticDirection::Next),
                Some(byte),
                "{file}"
            );
            assert_eq!(
                target_byte(&document, source.len(), DiagnosticDirection::Previous),
                Some(byte),
                "{file}"
            );
        }
        let plain = PreviewText::for_path("[invalid JSON".into(), Path::new("s.txt"));
        assert_eq!(target_byte(&plain, 0, DiagnosticDirection::Next), None);
    }

    #[test]
    fn virtualized_documents_keep_precise_navigation_offsets() {
        let content = "\n".repeat(25_005) + "последний=\\uXYZQ\n";
        let document = PreviewText::for_path(content, Path::new("big.properties"));
        assert!(document.pathological_editor_size());
        assert_eq!(
            target(&document, (1, 1), DiagnosticDirection::Next),
            Some((25_006, 11))
        );
    }
}
