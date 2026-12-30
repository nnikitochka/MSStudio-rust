//! Панель проблем: только авторитетная диагностика текущего документа.
use std::{borrow::Cow, sync::Arc};

use super::{Action, Control, FocusTarget, Icon, PanelId, Presentation, display_native_path};
use crate::{
    localization::{Key, Localization},
    workspace::{FileId, FileKind, SyntaxDiagnosticKind, SyntaxFormat},
};

pub struct ProblemRow {
    pub warning: bool,
    pub message: Key,
    pub required_path: Option<Arc<str>>,
    pub provider_message: Option<Arc<crate::domain::provider::ProviderDiagnostic>>,
    pub line: usize,
    pub action: Option<Action>,
}

impl ProblemRow {
    pub fn text(&self, localization: Localization) -> Cow<'static, str> {
        if let Some(detail) = &self.provider_message {
            return Cow::Owned(detail.message.clone());
        }
        localized_diagnostic(localization, self.message, self.required_path.as_deref())
    }
}

pub struct ProblemFile {
    pub id: FileId,
    pub name: Arc<str>,
    pub directory: String,
    pub kind: FileKind,
    pub rows: Vec<ProblemRow>,
    pub count_label: Option<Key>,
    pub notice: Option<Key>,
}

pub struct ProblemsModel {
    pub title: Key,
    pub active: bool,
    pub hide: Control,
    pub focus_action: Action,
    pub maximize_action: Action,
    pub file: Option<ProblemFile>,
}

impl Presentation {
    pub(super) fn problems_model(&self, active_file: Option<FileId>) -> ProblemsModel {
        ProblemsModel {
            title: Key::ProblemsTitle,
            active: self.focus == FocusTarget::Panel(PanelId::Problems),
            hide: Control::new(
                Key::ProblemsHide,
                Icon::HideToolWindow,
                Action::HidePanel(PanelId::Problems),
            ),
            focus_action: Action::FocusPanel(PanelId::Problems),
            maximize_action: Action::TogglePanelMaximized(PanelId::Problems),
            file: active_file.and_then(|id| self.problem_file(id)),
        }
    }

    fn problem_file(&self, id: FileId) -> Option<ProblemFile> {
        let meta = self.workspace.file(id)?;
        let directory = meta
            .source
            .as_ref()
            .and_then(|source| {
                let root = self.workspace.root_binding(source.root_id())?;
                Some(display_native_path(
                    &root.path().join(source.relative_path().parent()?),
                ))
            })
            .unwrap_or_else(|| {
                meta.directory
                    .iter()
                    .map(AsRef::as_ref)
                    .collect::<Vec<&str>>()
                    .join("/")
            });
        let generation = self.workspace.edit_generation(id);
        let revision = self
            .workspace
            .editor_buffer_view(id)
            .map(|view| view.revision);
        let document = self.workspace.document(id);
        let mut rows = Vec::new();
        let mut notice = Some(Key::ProblemsUnavailable);
        if let Some(document) = &document {
            if let Some(analysis) = document.highlight_analysis() {
                let current = document.diagnostics_current();
                let format = analysis.format();
                notice = None;
                for diagnostic in analysis.display_diagnostics() {
                    if diagnostic.kind.is_problem() {
                        let byte = diagnostic.range.start;
                        // В списке нужен номер строки, без лишнего подсчёта
                        // UTF-8 столбца длинной строки на каждом кадре.
                        rows.push(ProblemRow {
                            warning: !diagnostic.kind.is_error(),
                            message: diagnostic_error_key(
                                format,
                                diagnostic.kind,
                                diagnostic.reason,
                            ),
                            required_path: required_path(diagnostic.reason).cloned(),
                            provider_message: match diagnostic.reason {
                                Some(crate::domain::DiagnosticReason::Provider(detail)) => {
                                    Some(detail.clone())
                                }
                                _ => None,
                            },
                            line: document.line_index(byte) + 1,
                            action: current.then_some(Action::NavigateDiagnosticAt(
                                id, generation, revision, byte,
                            )),
                        });
                    } else if notice.is_none() {
                        // Лимит/неполный анализ не являются ошибкой в файле.
                        notice = Some(diagnostic_error_key(
                            format,
                            diagnostic.kind,
                            diagnostic.reason,
                        ));
                    }
                }
                if !current && document.published_counts().is_some_and(|s| s.unavailable) {
                    notice = Some(diagnostic_error_key(
                        format,
                        SyntaxDiagnosticKind::Unavailable,
                        None,
                    ));
                } else if !current && !rows.is_empty() {
                    notice = Some(Key::ProblemsChecking);
                }
                if rows.is_empty() && notice.is_none() {
                    notice = Some(if current {
                        Key::ProblemsNone
                    } else {
                        Key::ProblemsChecking
                    });
                }
            } else if document.syntax_format().is_some() {
                notice = Some(Key::ProblemsChecking);
            }
        }
        let count_label = if notice.is_none()
            || notice == Some(Key::ProblemsNone)
            || (notice == Some(Key::ProblemsChecking) && !rows.is_empty())
        {
            Some(Key::ProblemsCount)
        } else if !rows.is_empty() {
            Some(Key::ProblemsPartialCount)
        } else {
            None
        };
        Some(ProblemFile {
            id,
            name: meta.name.clone(),
            directory,
            kind: meta.kind,
            rows,
            count_label,
            notice,
        })
    }
}

fn required_path(reason: Option<&crate::domain::DiagnosticReason>) -> Option<&Arc<str>> {
    match reason {
        Some(crate::domain::DiagnosticReason::Extension(reason)) => reason.required_path(),
        _ => None,
    }
}

fn localized_diagnostic(
    localization: Localization,
    key: Key,
    path: Option<&str>,
) -> Cow<'static, str> {
    let template = localization.text(key);
    if let Some(path) = path {
        Cow::Owned(template.replace("{path}", path))
    } else {
        Cow::Borrowed(template)
    }
}

/// Одна локализация подробности ошибки для Problems и всех подсказок.
pub fn diagnostic_error_text(
    localization: Localization,
    format: SyntaxFormat,
    kind: SyntaxDiagnosticKind,
    reason: Option<&crate::domain::DiagnosticReason>,
) -> Cow<'static, str> {
    if let Some(crate::domain::DiagnosticReason::Provider(detail)) = reason {
        return Cow::Owned(detail.message.clone());
    }
    localized_diagnostic(
        localization,
        diagnostic_error_key(format, kind, reason),
        required_path(reason).map(AsRef::as_ref),
    )
}

pub fn diagnostic_error_key(
    format: SyntaxFormat,
    kind: SyntaxDiagnosticKind,
    reason: Option<&crate::domain::DiagnosticReason>,
) -> Key {
    if let Some(reason) = reason {
        return super::diagnostic_reason::reason_key(reason);
    }

    use SyntaxDiagnosticKind::*;
    match (format, kind) {
        (SyntaxFormat::Yaml, Syntax) => Key::YamlSyntaxError,
        (SyntaxFormat::Yaml, DuplicateKey) => Key::YamlKeyRepeated,
        (_, UnknownAlias) => Key::YamlUnknownAlias,
        (_, UnusedInclude) => Key::HoconUnusedInclude,
        (_, UnresolvedReference) => Key::HoconUnresolvedReference,
        (_, InvalidUnicodeEscape) => Key::PropertiesUnicodeEscapeError,
        (SyntaxFormat::Hocon, InvalidEscape) => Key::HoconEscapeError,
        (_, InvalidEscape) => Key::JsonEscapeError,
        (SyntaxFormat::Yaml, ResourceLimit) => Key::YamlResourceLimit,
        (SyntaxFormat::Yaml, Unavailable) => Key::YamlUnavailable,
        (SyntaxFormat::Toml, Syntax) => Key::TomlSyntaxError,
        (SyntaxFormat::Toml, DuplicateKey) => Key::TomlKeyRepeated,
        (SyntaxFormat::Toml, ResourceLimit) => Key::TomlResourceLimit,
        (SyntaxFormat::Toml, Unavailable) => Key::TomlUnavailable,
        (SyntaxFormat::Properties, Syntax | DuplicateKey) => Key::PropertiesSyntaxError,
        (SyntaxFormat::Properties, ResourceLimit) => Key::PropertiesResourceLimit,
        (SyntaxFormat::Properties, Unavailable) => Key::PropertiesUnavailable,
        (SyntaxFormat::Snbt, Syntax | DuplicateKey) => Key::NbtInvalidSnbt,
        (SyntaxFormat::Snbt, ResourceLimit) => Key::NbtSnbtLimit,
        (SyntaxFormat::Snbt, Unavailable) => Key::NbtSnbtUnavailable,
        (SyntaxFormat::Json, Syntax | DuplicateKey) => Key::JsonSyntaxError,
        (SyntaxFormat::Json, ResourceLimit) => Key::JsonResourceLimit,
        (SyntaxFormat::Json, Unavailable) => Key::JsonUnavailable,
        (SyntaxFormat::Hocon, Syntax | DuplicateKey) => Key::HoconSyntaxError,
        (SyntaxFormat::Hocon, ResourceLimit) => Key::HoconResourceLimit,
        (SyntaxFormat::Hocon, Unavailable) => Key::HoconUnavailable,
        (SyntaxFormat::Provider(_), Syntax | DuplicateKey) => Key::ExtensionError,
        (SyntaxFormat::Provider(_), ResourceLimit) => Key::ScriptResourceLimit,
        (SyntaxFormat::Provider(_), Unavailable) => Key::LanguageProviderUnavailable,
        (_, ExtensionWarning) => Key::ExtensionPartial,
        (SyntaxFormat::Script(_), Syntax | DuplicateKey) => Key::ScriptSyntaxError,
        (SyntaxFormat::Script(_), ResourceLimit) => Key::ScriptResourceLimit,
        (SyntaxFormat::Script(_), Unavailable) => Key::ScriptUnavailable,
        (_, Uncertain) => Key::ScriptUncertain,
        (_, Extension) => Key::ExtensionError,
        (_, ExtensionPartial) => Key::ExtensionPartial,
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn fixture_with_problem() -> Presentation {
    use crate::domain::projects::ProjectError;
    use crate::workspace::LoadedDocument;
    let mut state = Presentation::default();
    let file = FileId::ServerProperties;
    assert!(state.workspace.insert_loaded(
        file,
        LoadedDocument::new(
            "name=valid\nключ=\\uXYZQ\n".to_owned(),
            Err(ProjectError::RecoveryConflict),
            std::path::Path::new("probe.properties"),
        )
    ));
    state.dispatch(Action::ActivatePanel(PanelId::Problems));
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        presentation::{EditorBatch, EditorInput, Effect},
        workspace::LoadedDocument,
    };
    use std::{path::Path, time::Instant};

    #[test]
    fn yaml_lone_dash_reason_reaches_problems_and_exact_position() {
        let mut state = Presentation::default();
        let file = FileId::ServerProperties;
        let source = "chunks:\n  auto-save-interval: default\n  delay-chunk-unloads-by: 10s\n  entity-per-chunk-save-limit:\n    arrow: -1\n    ender_pearl: -1\n    experience_orb: -1\n    fireball: -1\n    small_fireball: -1\n    snowball: -1\n  fixed-chunk-inhabited-time: -";
        assert!(state.workspace.insert_loaded(
            file,
            LoadedDocument::new(source.to_owned(), Ok(None), Path::new("probe.yml"))
        ));
        let document = state.workspace.document(file).unwrap();
        let diagnostic = document
            .analysis()
            .unwrap()
            .diagnostics()
            .find(|diagnostic| diagnostic.kind.is_error())
            .unwrap();
        assert_eq!(diagnostic.range, &(source.len() - 1..source.len()));
        assert_eq!(
            diagnostic.reason,
            Some(&crate::domain::DiagnosticReason::Yaml(
                crate::domain::yaml::YamlDiagnosticReason::BlockSequenceEntryNotAllowed
            ))
        );
        let problem = state.problems_model(Some(file)).file.unwrap();
        assert_eq!(problem.rows.len(), 1);
        assert_eq!(problem.rows[0].line, 11);
        assert!(problem.rows[0].message == Key::YamlReasonBlockSequenceEntryNotAllowed);
    }

    #[test]
    fn extension_violation_uses_existing_problem_navigation_not_syntax_error() {
        let mut state = Presentation::default();
        let file = FileId::ServerProperties;
        let source = "groups:\n  primary:\n    max_connections: 51\n";
        let path = Path::new("plugins/ExamplePlugin/config.yml");
        let mut document = LoadedDocument::new(source.to_owned(), Ok(None), path);
        document.preview = crate::workspace::PreviewText::for_path_with_registry(
            source.to_owned(),
            path,
            &crate::extensions::example_fixture(),
        );
        assert!(state.workspace.insert_loaded(file, document));
        let problem = state.problems_model(Some(file)).file.unwrap();
        assert_eq!(problem.rows.len(), 1);
        assert_eq!(problem.rows[0].line, 3);
        assert!(problem.rows[0].message == Key::ExtensionRange);
        let preview = state.workspace.document(file).unwrap();
        assert_eq!(
            preview.first_error().unwrap().kind,
            SyntaxDiagnosticKind::Extension
        );
    }

    #[test]
    fn missing_required_path_reaches_problem_row_and_first_error_location() {
        let mut registry = msstudio_extensions::Registry::default();
        registry.register(msstudio_extensions::Manifest::parse(br#"{
            "api_version":1,"id":"example.required","file":["plugins","ExamplePlugin","config.yml"],
            "rules":[
                {"path":["items","*","attributes"],"constraint":{"type":"mapping"}},
                {"path":["items","*","attributes","damage"],"required":true,"constraint":{"type":"integer","min":0,"max":99}}
            ]
        }"#).unwrap()).unwrap();
        let mut state = Presentation::default();
        let file = FileId::ServerProperties;
        let source = "items:\n  STONE:\n    attributes: {}\n";
        let path = Path::new("plugins/ExamplePlugin/config.yml");
        let mut document = LoadedDocument::new(source.to_owned(), Ok(None), path);
        document.preview = crate::workspace::PreviewText::for_path_with_registry(
            source.to_owned(),
            path,
            &registry,
        );
        assert!(state.workspace.insert_loaded(file, document));
        let preview = state.workspace.document(file).unwrap();
        let diagnosis = preview.first_error().unwrap();
        assert_eq!(diagnosis.kind, SyntaxDiagnosticKind::Extension);
        assert_eq!(diagnosis.line, 3);
        let problems = state.problems_model(Some(file)).file.unwrap();
        let [row] = problems.rows.as_slice() else {
            panic!("one missing field")
        };
        assert!(row.message == Key::ExtensionMissingRequired);
        assert_eq!(
            row.required_path.as_deref(),
            Some("items.STONE.attributes.damage")
        );
        assert_eq!(row.line, diagnosis.line);
        let message = row.text(Localization::russian());
        assert!(message.contains("items.STONE.attributes.damage"));
        assert_eq!(
            message,
            diagnostic_error_text(
                Localization::russian(),
                SyntaxFormat::Yaml,
                diagnosis.kind,
                diagnosis.reason.as_ref()
            )
        );
        assert!(!message.contains("{path}"));
    }

    #[test]
    fn current_file_row_targets_exact_error_and_rejects_reloaded_generation() {
        let mut state = Presentation::default();
        let file = FileId::ServerProperties;
        let source = "name=valid\nключ=\\uXYZQ\n";
        // Чистый диск можно перечитать; конфликт восстановления
        // намеренно запрещает замену поколения и не подходит для теста.
        assert!(state.workspace.insert_loaded(
            file,
            LoadedDocument::new(source.to_owned(), Ok(None), Path::new("probe.properties"))
        ));
        state.dispatch(Action::ActivatePanel(PanelId::Problems));
        let old = state.workspace.document(file).unwrap();
        let model = state.model();
        assert!(model.terminal.is_none());
        let problems = model.problems.unwrap();
        assert!(problems.active);
        let problematic = problems.file.unwrap();
        assert_eq!(problematic.id, file);
        assert_eq!(problematic.rows.len(), 1);
        let row = &problematic.rows[0];
        assert_eq!(row.line, 2);
        let expected = old
            .analysis()
            .unwrap()
            .diagnostics()
            .find(|d| d.kind.is_error())
            .unwrap();
        assert_eq!(state.dispatch(row.action.unwrap()), Effect::Changed);
        assert_eq!(
            state.workspace.caret(file),
            old.line_column(expected.range.start)
        );
        assert_eq!(state.focus, FocusTarget::Editor);
        assert!(
            old.text
                .same_identity(&state.workspace.document(file).unwrap().text)
        );
        assert!(state.model().editor.document.unwrap().reveal_caret);
        assert!(state.workspace.insert_loaded(
            file,
            LoadedDocument::new(
                "name=valid\nключ=\\uXYZQ\n".to_owned(),
                Ok(None),
                Path::new("probe.properties"),
            )
        ));
        assert_eq!(state.dispatch(row.action.unwrap()), Effect::None);
        state.workspace.open(FileId::Plugin);
        assert_eq!(state.dispatch(row.action.unwrap()), Effect::None);
        let other = state.model().problems.unwrap().file.unwrap();
        assert_eq!(other.id, FileId::Plugin);
        assert!(other.rows.is_empty());
        assert!(other.notice == Some(Key::ProblemsUnavailable));
        assert!(state.problems_model(None).file.is_none());
    }

    #[test]
    fn unchanged_problem_remains_visible_without_a_pending_navigation_action() {
        let mut state = Presentation::default();
        let id = FileId::ServerProperties;
        let source = "name=ok\nkey=\\uXYZQ\n";
        assert!(state.workspace.insert_loaded(
            id,
            LoadedDocument::new(source.to_owned(), Ok(None), Path::new("probe.properties"))
        ));
        state.dispatch(Action::ActivatePanel(PanelId::Problems));
        let row = state.model().problems.unwrap().file.unwrap().rows.remove(0);
        let old_action = row.action.expect("checked row");
        state.dispatch(Action::FocusEditor);
        let view = state.workspace.editor_buffer_view(id).unwrap();
        assert!(
            state
                .apply_editor_batch(
                    EditorBatch {
                        id,
                        epoch: state.workspace.epoch(),
                        generation: state.workspace.edit_generation(id),
                        revision: view.revision,
                        commands: vec![EditorInput::ReplaceRange {
                            range: 5..5,
                            text: "Ж".to_owned()
                        }],
                    },
                    Instant::now()
                )
                .changed
        );
        let pending = state.model().problems.unwrap().file.unwrap();
        assert_eq!(pending.rows.len(), 1);
        assert!(pending.rows[0].action.is_none());
        assert_eq!(pending.rows[0].line, row.line);
        assert!(
            pending.rows[0].message == row.message && pending.notice == Some(Key::ProblemsChecking)
        );
        assert_eq!(state.dispatch(old_action), Effect::None);
    }

    #[test]
    fn pending_new_revision_never_exposes_old_problem_rows() {
        let mut state = Presentation::default();
        let id = FileId::ServerProperties;
        let source = "key=\\uXYZQ\n";
        assert!(state.workspace.insert_loaded(
            id,
            LoadedDocument::new(source.to_owned(), Ok(None), Path::new("probe.properties"))
        ));
        state.dispatch(Action::ActivatePanel(PanelId::Problems));
        let action = state.model().problems.unwrap().file.unwrap().rows[0]
            .action
            .unwrap();
        state.dispatch(Action::FocusEditor);
        let view = state.workspace.editor_buffer_view(id).unwrap();
        let changed = state.apply_editor_batch(
            EditorBatch {
                id,
                epoch: state.workspace.epoch(),
                generation: state.workspace.edit_generation(id),
                revision: view.revision,
                commands: vec![EditorInput::ReplaceRange {
                    range: 0..source.len(),
                    text: "key=valid\n".to_owned(),
                }],
            },
            Instant::now(),
        );
        assert!(changed.changed);
        let pending = state.model().problems.unwrap().file.unwrap();
        assert!(pending.rows.is_empty());
        assert!(
            pending.notice == Some(Key::ProblemsChecking)
                || pending.notice == Some(Key::ProblemsNone)
        );
        assert_eq!(state.dispatch(action), Effect::None);
    }

    #[test]
    fn lower_panels_have_independent_session_sizes_and_restore_only_one() {
        use crate::domain::session::WindowState;
        let mut state = fixture_with_problem();
        state.dispatch(Action::ResizePanel(PanelId::Problems, 4200));
        state.dispatch(Action::ActivatePanel(PanelId::Terminal));
        assert!(state.model().problems.is_none());
        state.dispatch(Action::ResizePanel(PanelId::Terminal, 2100));
        state.dispatch(Action::ActivatePanel(PanelId::Problems));
        assert!(state.model().terminal.is_none());
        state.dispatch(Action::TogglePanelMaximized(PanelId::Problems));
        state.dispatch(Action::ToggleAllPanels);
        let snapshot = state.session_snapshot(WindowState::default());
        let mut restored = Presentation::default();
        let _ = restored
            .load_session(serde_json::from_slice(&serde_json::to_vec(&snapshot).unwrap()).unwrap());
        restored.dispatch(Action::ToggleAllPanels);
        let restored_model = restored.model();
        assert!(restored_model.terminal.is_none());
        assert!(restored_model.problems.is_some());
        assert_eq!(restored_model.maximized_panel, Some(PanelId::Problems));
        assert_eq!(restored_model.sizes.problems_ratio, 4200);
        assert_eq!(restored_model.sizes.terminal_ratio, 2100);
        restored.dispatch(Action::FocusEditor);
        restored.dispatch(Action::TogglePanel(PanelId::Problems));
        assert!(restored.model().problems.is_none());
    }
}
