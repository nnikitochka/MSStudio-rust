//! Тематическая форма. Проекция закрытых файлов не владеет текстом;
//! фактические изменения идут только в канонический буфер и штатный save.
use std::{collections::HashMap, sync::Arc, time::Instant};

use super::{
    Action, EditorBatch, EditorInput, Effect, FocusTarget, PanelId, Presentation, ProjectOperation,
};
use crate::{
    configuration::{ConfigurationProjection, configuration_field_supported},
    domain::{
        editor_engine::Revision,
        projects::{ProjectError, ProjectFileId, ProjectId, RootBinding, ServerRootId},
    },
    localization::Key,
    workspace::{EditStatus, FileId, LoadedDocument},
};

pub use crate::configuration::{
    ConfigurationFieldSpec, ConfigurationFile, ConfigurationGroup, ConfigurationValue,
    ConfigurationValueKind, MAX_CONFIGURATION_SECRET_BYTES,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConfigurationTarget {
    // Revision включает уникальный id экземпляра буфера. Текущие generation
    // и registered binding дополнительно проверяются непосредственно при записи.
    Open {
        file: FileId,
        epoch: u64,
        revision: Revision,
    },
    Projected {
        file: FileId,
        epoch: u64,
        serial: u64,
    },
}

impl ConfigurationTarget {
    fn file(self) -> FileId {
        match self {
            Self::Open { file, .. } | Self::Projected { file, .. } => file,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ConfigurationChange {
    pub target: ConfigurationTarget,
    edit: ConfigurationEdit,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ConfigurationEdit {
    Bool { field: u8, value: bool },
    Integer { field: u8, value: i32 },
    Choice { field: u8, value: u8 },
    NotEditable,
}

impl ConfigurationChange {
    pub fn new(target: ConfigurationTarget, field: u8, value: ConfigurationValue) -> Self {
        let edit = match value {
            ConfigurationValue::Bool(value) => ConfigurationEdit::Bool { field, value },
            ConfigurationValue::Integer(value) => ConfigurationEdit::Integer { field, value },
            ConfigurationValue::Choice(value) => ConfigurationEdit::Choice { field, value },
            ConfigurationValue::SecretPresent => ConfigurationEdit::NotEditable,
        };
        Self { target, edit }
    }
}

impl ConfigurationEdit {
    fn field_and_value(self) -> Option<(u8, ConfigurationValue)> {
        Some(match self {
            Self::Bool { field, value } => (field, ConfigurationValue::Bool(value)),
            Self::Integer { field, value } => (field, ConfigurationValue::Integer(value)),
            Self::Choice { field, value } => (field, ConfigurationValue::Choice(value)),
            Self::NotEditable => return None,
        })
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<ConfigurationChange>() <= 48);

/// Текст передаётся только для явной правки выбранного секретного поля.
/// Намерения не Debug, не Clone, не хранятся в общем Copy Action.
pub enum ConfigurationSecretInput {
    Draft {
        target: ConfigurationTarget,
        field: u8,
        text: String,
    },
    Commit {
        target: ConfigurationTarget,
        field: u8,
        text: String,
    },
}

pub struct ConfigurationSecretModel {
    pub revealed: Option<Arc<str>>,
    pub draft: Option<String>,
}

pub struct ConfigurationGroupRow {
    pub group: ConfigurationGroup,
    pub selected: bool,
    pub action: Action,
}

pub struct ConfigurationFieldRow {
    pub kind: ConfigurationFile,
    pub index: u8,
    pub value: ConfigurationValue,
    pub target: Option<ConfigurationTarget>,
    pub editable: bool,
    pub secret: Option<ConfigurationSecretModel>,
}

pub struct ConfigurationModel {
    pub active: bool,
    pub root: Option<ServerRootId>,
    pub root_name: Option<String>,
    pub groups: Vec<ConfigurationGroupRow>,
    pub selected: Option<ConfigurationGroup>,
    pub fields: Vec<ConfigurationFieldRow>,
    pub notice: Option<Key>,
    pub loading: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigurationScope {
    pub(crate) project: ProjectId,
    pub(crate) root: ServerRootId,
    pub(crate) binding: RootBinding,
    epoch: u64,
    files: [Option<FileId>; ConfigurationFile::ALL.len()],
}

#[derive(Debug, PartialEq)]
pub struct ConfigurationRead {
    pub(crate) scope: ConfigurationScope,
    serial: u64,
    pub(crate) sources: Vec<(FileId, ProjectFileId)>,
    pub(crate) document: bool,
}

pub struct ConfigurationReadResult {
    pub(crate) request: ConfigurationRead,
    pub(crate) files: Vec<(FileId, Result<ConfigurationReadData, ProjectError>)>,
}

pub(crate) enum ConfigurationReadData {
    Projection(Option<ConfigurationProjection>),
    Document(Box<LoadedDocument>),
}

enum ConfigurationPending {
    Project,
    Load {
        target: ConfigurationTarget,
        field: u8,
        intent: ConfigurationIntent,
    },
}

enum ConfigurationIntent {
    Value(ConfigurationValue),
    Secret(String),
    Reveal,
}

struct SecretState {
    target: ConfigurationTarget,
    field: u8,
    revealed: Option<Arc<str>>,
    draft: Option<String>,
}

#[derive(Default)]
pub(super) struct ConfigurationState {
    scope: Option<ConfigurationScope>,
    serial: u64,
    ready: bool,
    resident: [bool; ConfigurationFile::ALL.len()],
    fields: HashMap<FileId, ConfigurationProjection>,
    selected: Option<ConfigurationGroup>,
    pending: Option<ConfigurationPending>,
    secret: Option<SecretState>,
}

impl ConfigurationState {
    fn clear(&mut self) {
        self.scope = None;
        self.fields.clear();
        self.ready = false;
        self.pending = None;
        self.secret = None;
        self.resident.fill(false);
    }
}

impl Presentation {
    pub fn dismiss_configuration_context(&mut self) {
        self.configuration.secret = None;
        // A pending read is harmless, but no longer owns an edit/reveal.
        if matches!(
            self.configuration.pending,
            Some(ConfigurationPending::Load { .. })
        ) {
            self.configuration.pending = None;
        }
    }

    fn active_configuration_scope(&self) -> Option<ConfigurationScope> {
        if !self.panel_visible(PanelId::Configuration) {
            return None;
        }
        let project = self.workspace.project_id()?;
        let root = self.workspace.active_root()?;
        let binding = self.workspace.root_binding(root)?.clone();
        Some(ConfigurationScope {
            project,
            root,
            binding,
            epoch: self.workspace.epoch(),
            files: self.workspace.configuration_files(root),
        })
    }

    fn configuration_actions_allowed(&self) -> bool {
        !self.project_busy()
            && !self.project_is_modal()
            && !self.show_menu
            && self.search.is_none()
            && self.switcher.is_none()
            && self.panel_visible(PanelId::Configuration)
    }

    /// Вызывается до построения модели. Проверяем только пять слотов
    /// известной схемы; чтение происходит однократно на существующем IO.
    pub fn request_configuration(&mut self) -> Effect {
        if self.project_is_modal()
            || self.show_menu
            || self.search.is_some()
            || self.switcher.is_some()
        {
            self.dismiss_configuration_context();
        }
        let Some(scope) = self.active_configuration_scope() else {
            self.configuration.clear();
            return Effect::None;
        };
        let resident = scope
            .files
            .map(|file| file.is_some_and(|id| self.workspace.has_preview(id)));
        let changed_scope = self.configuration.scope.as_ref() != Some(&scope);
        let lost_document = self
            .configuration
            .resident
            .iter()
            .zip(resident)
            .any(|(&old, now)| old && !now);
        if changed_scope || lost_document {
            let same_root = self.configuration.scope.as_ref().is_some_and(|old| {
                old.project == scope.project
                    && old.binding == scope.binding
                    && old.epoch == scope.epoch
            });
            if !same_root {
                self.configuration.fields.clear();
            }
            self.configuration
                .fields
                .retain(|file, _| scope.files.contains(&Some(*file)));
            self.configuration.scope = Some(scope.clone());
            self.configuration.serial = self.configuration.serial.wrapping_add(1);
            self.configuration.ready = false;
            self.configuration.pending = None;
            self.configuration.secret = None;
        }
        self.configuration.resident = resident;
        for (file, resident) in scope.files.into_iter().zip(resident) {
            if let Some(file) = file
                && resident
            {
                self.configuration.fields.remove(&file);
            }
        }
        if self.configuration.secret.as_ref().is_some_and(|secret| {
            self.configuration_target(secret.target.file()) != Some(secret.target)
                || !self
                    .configuration_selected_group()
                    .is_some_and(|group| group == ConfigurationGroup::Security)
                || self.project_is_modal()
                || self.show_menu
                || self.search.is_some()
                || self.switcher.is_some()
        }) {
            self.configuration.secret = None;
        }
        if self.configuration.ready
            || self.configuration.pending.is_some()
            || !self.configuration_actions_allowed()
        {
            return if changed_scope {
                Effect::Changed
            } else {
                Effect::None
            };
        }
        let sources: Vec<_> = scope
            .files
            .into_iter()
            .flatten()
            .filter(|file| !self.workspace.has_preview(*file))
            .filter_map(|file| Some((file, self.registered_file(file)?.2.clone())))
            .collect();
        if sources.is_empty() {
            self.configuration.ready = true;
            return Effect::Changed;
        }
        let request = ConfigurationRead {
            scope,
            serial: self.configuration.serial,
            sources,
            document: false,
        };
        let effect = self
            .projects
            .request(ProjectOperation::ReadConfiguration(Box::new(request)));
        if matches!(effect, Effect::Project(_)) {
            self.configuration.pending = Some(ConfigurationPending::Project);
        }
        effect
    }

    fn configuration_target(&self, file: FileId) -> Option<ConfigurationTarget> {
        if !self.panel_visible(PanelId::Configuration) {
            return None;
        }
        let (_, root, source) = self.registered_file(file)?;
        if self.workspace.active_root() != Some(root.id()) {
            return None;
        }
        let kind = ConfigurationFile::for_path(source.relative_path())?;
        if self.workspace.configuration_files(root.id())[kind as usize] != Some(file) {
            return None;
        }
        let epoch = self.workspace.epoch();
        if self.workspace.has_preview(file) {
            let document = self.workspace.document(file)?;
            let snapshot = document.configuration()?;
            if !snapshot.confirmed || snapshot.file != kind {
                return None;
            }
            return Some(ConfigurationTarget::Open {
                file,
                epoch,
                revision: self.workspace.editor_buffer_view(file)?.revision,
            });
        }
        let scope = self.active_configuration_scope()?;
        if self.configuration.scope.as_ref() != Some(&scope)
            || !self.configuration.ready
            || !self
                .configuration
                .fields
                .get(&file)
                .is_some_and(|projection| {
                    projection.snapshot.confirmed && projection.snapshot.file == kind
                })
        {
            return None;
        }
        Some(ConfigurationTarget::Projected {
            file,
            epoch,
            serial: self.configuration.serial,
        })
    }

    fn configuration_editable(&self, target: ConfigurationTarget) -> bool {
        self.configuration_actions_allowed()
            && match target {
                ConfigurationTarget::Open { file, .. } => {
                    self.workspace.can_edit(file)
                        && matches!(
                            self.workspace.edit_status(file),
                            EditStatus::Clean | EditStatus::Pending | EditStatus::Recovered
                        )
                }
                ConfigurationTarget::Projected { file, .. } => {
                    self.configuration
                        .fields
                        .get(&file)
                        .is_some_and(|p| p.editable)
                        && self.workspace.can_open_tab(file)
                }
            }
    }

    fn all_configuration_fields(&self) -> Vec<ConfigurationFieldRow> {
        let Some(root) = self.workspace.active_root() else {
            return Vec::new();
        };
        let scope_current = self.active_configuration_scope().is_some_and(|scope| {
            self.configuration.scope.as_ref().is_some_and(|current| {
                current.project == scope.project
                    && current.binding == scope.binding
                    && current.epoch == scope.epoch
            })
        });
        let mut rows = Vec::new();
        for (kind, file) in ConfigurationFile::ALL
            .into_iter()
            .zip(self.workspace.configuration_files(root))
        {
            let Some(file) = file else {
                continue;
            };
            let target = self.configuration_target(file);
            let editable = target.is_some_and(|target| self.configuration_editable(target));
            let doc = self.workspace.document(file);
            let snapshot = if self.workspace.has_preview(file) {
                doc.as_ref().and_then(|doc| doc.configuration())
            } else if scope_current {
                self.configuration.fields.get(&file).map(|p| &p.snapshot)
            } else {
                None
            };
            let Some(snapshot) = snapshot.filter(|snapshot| snapshot.file == kind) else {
                continue;
            };
            for field in snapshot.fields.iter() {
                if doc.as_ref().is_some_and(|doc| {
                    !configuration_field_supported(
                        doc,
                        self.workspace.edit_encoding(file),
                        snapshot,
                        field,
                    )
                }) {
                    continue;
                }
                let secret = self
                    .configuration
                    .secret
                    .as_ref()
                    .filter(|secret| {
                        Some(secret.target) == target
                            && secret.field == field.index
                            && self.configuration_actions_allowed()
                    })
                    .map(|secret| ConfigurationSecretModel {
                        revealed: secret.revealed.clone(),
                        draft: secret.draft.clone(),
                    });
                rows.push(ConfigurationFieldRow {
                    kind,
                    index: field.index,
                    value: field.value,
                    target,
                    editable,
                    secret,
                });
            }
        }
        rows
    }

    fn configuration_selected_group(&self) -> Option<ConfigurationGroup> {
        let rows = self.all_configuration_fields();
        self.configuration_group_for(&rows)
    }

    fn configuration_group_for(
        &self,
        rows: &[ConfigurationFieldRow],
    ) -> Option<ConfigurationGroup> {
        let has = |group| {
            rows.iter()
                .any(|row| row.kind.fields()[usize::from(row.index)].group == group)
        };
        self.configuration
            .selected
            .filter(|group| has(*group))
            .or_else(|| {
                ConfigurationGroup::ALL
                    .into_iter()
                    .find(|&group| has(group))
            })
    }

    pub(super) fn configuration_model(&self) -> ConfigurationModel {
        let root = self.workspace.active_root();
        let root_name = self
            .projects
            .active_project()
            .and_then(|project| project.roots().iter().find(|r| Some(r.id()) == root))
            .map(|root| root.name().to_owned());
        let rows = self.all_configuration_fields();
        let selected = self.configuration_group_for(&rows);
        let groups = ConfigurationGroup::ALL
            .into_iter()
            .filter(|&group| {
                rows.iter()
                    .any(|row| row.kind.fields()[usize::from(row.index)].group == group)
            })
            .map(|group| ConfigurationGroupRow {
                group,
                selected: Some(group) == selected,
                action: Action::SelectConfigurationGroup(group),
            })
            .collect();
        let fields: Vec<_> = rows
            .into_iter()
            .filter(|row| Some(row.kind.fields()[usize::from(row.index)].group) == selected)
            .collect();
        let loading = root.is_some_and(|id| {
            self.workspace.root_health(id) == Some(crate::workspace::RootHealth::Pending)
        }) || self.active_configuration_scope().is_some_and(|scope| {
            self.configuration.scope.as_ref() != Some(&scope) || !self.configuration.ready
        }) || self.configuration.pending.is_some();
        let notice = if loading {
            None
        } else if root.is_none_or(|root| {
            self.workspace
                .configuration_files(root)
                .iter()
                .all(Option::is_none)
        }) {
            Some(Key::ConfigurationNoFiles)
        } else if fields.is_empty() {
            Some(Key::ConfigurationNoFields)
        } else if fields.iter().all(|field| !field.editable) {
            Some(Key::ConfigurationReadOnly)
        } else {
            None
        };
        ConfigurationModel {
            active: self.focus == FocusTarget::Panel(PanelId::Configuration),
            root,
            root_name,
            groups,
            selected,
            fields,
            notice,
            loading,
        }
    }

    pub(super) fn select_configuration_group(&mut self, group: ConfigurationGroup) -> Effect {
        if !self.panel_visible(PanelId::Configuration)
            || !self
                .all_configuration_fields()
                .iter()
                .any(|row| row.kind.fields()[usize::from(row.index)].group == group)
        {
            return Effect::None;
        }
        self.configuration.selected = Some(group);
        self.dismiss_configuration_context();
        self.focus_panel(PanelId::Configuration);
        Effect::Changed
    }

    pub(super) fn change_configuration(&mut self, change: ConfigurationChange) -> Effect {
        let Some((field, value)) = change.edit.field_and_value() else {
            return Effect::None;
        };
        self.configuration_intent(change.target, field, ConfigurationIntent::Value(value))
    }

    fn configuration_secret_valid(&self, target: ConfigurationTarget, field: u8) -> bool {
        self.configuration_actions_allowed()
            && self.configuration_target(target.file()) == Some(target)
            && self.configuration_selected_group() == Some(ConfigurationGroup::Security)
            && self.all_configuration_fields().iter().any(|row| {
                row.target == Some(target)
                    && row.index == field
                    && row.value == ConfigurationValue::SecretPresent
            })
    }

    pub(super) fn toggle_configuration_secret(
        &mut self,
        target: ConfigurationTarget,
        field: u8,
    ) -> Effect {
        if !self.configuration_secret_valid(target, field) {
            return Effect::None;
        }
        if self
            .configuration
            .secret
            .as_ref()
            .is_some_and(|s| s.target == target && s.field == field && s.revealed.is_some())
        {
            self.configuration.secret = None;
            return Effect::Changed;
        }
        self.configuration.secret = None;
        self.configuration_intent(target, field, ConfigurationIntent::Reveal)
    }

    pub(super) fn begin_configuration_secret_edit(
        &mut self,
        target: ConfigurationTarget,
        field: u8,
    ) -> Effect {
        if !self.configuration_secret_valid(target, field) || !self.configuration_editable(target) {
            return Effect::None;
        }
        self.configuration.secret = Some(SecretState {
            target,
            field,
            revealed: None,
            draft: Some(String::new()),
        });
        self.focus_panel(PanelId::Configuration);
        Effect::Changed
    }

    pub(super) fn cancel_configuration_secret(&mut self) -> Effect {
        let pending = matches!(
            self.configuration.pending,
            Some(ConfigurationPending::Load {
                intent: ConfigurationIntent::Reveal | ConfigurationIntent::Secret(_),
                ..
            })
        );
        if pending {
            self.configuration.pending = None;
        }
        if self.configuration.secret.take().is_some() || pending {
            Effect::Changed
        } else {
            Effect::None
        }
    }

    pub fn dispatch_configuration_secret(&mut self, input: ConfigurationSecretInput) -> Effect {
        let (target, field, text, commit) = match input {
            ConfigurationSecretInput::Draft {
                target,
                field,
                text,
            } => (target, field, text, false),
            ConfigurationSecretInput::Commit {
                target,
                field,
                text,
            } => (target, field, text, true),
        };
        if text.len() > MAX_CONFIGURATION_SECRET_BYTES
            || !self.configuration_secret_valid(target, field)
            || !self.configuration_editable(target)
            || !self
                .configuration
                .secret
                .as_ref()
                .is_some_and(|s| s.target == target && s.field == field && s.draft.is_some())
        {
            return Effect::None;
        }
        if commit {
            self.configuration.secret = None;
            self.configuration_intent(target, field, ConfigurationIntent::Secret(text))
        } else {
            if let Some(secret) = self.configuration.secret.as_mut() {
                secret.draft = Some(text);
            }
            Effect::Changed
        }
    }

    fn configuration_intent(
        &mut self,
        target: ConfigurationTarget,
        field: u8,
        intent: ConfigurationIntent,
    ) -> Effect {
        let selected = self.configuration_selected_group();
        if !self.configuration_actions_allowed()
            || self.configuration_target(target.file()) != Some(target)
            || !matches!(intent, ConfigurationIntent::Reveal)
                && !self.configuration_editable(target)
            || !self.all_configuration_fields().iter().any(|row| {
                row.target == Some(target)
                    && row.index == field
                    && Some(row.kind.fields()[usize::from(field)].group) == selected
            })
        {
            return Effect::None;
        }
        match target {
            ConfigurationTarget::Open { .. } => {
                self.apply_configuration_intent(target, field, intent)
            }
            ConfigurationTarget::Projected { file, .. } => {
                let Some(scope) = self.active_configuration_scope() else {
                    return Effect::None;
                };
                let Some((_, _, source)) = self.registered_file(file) else {
                    return Effect::None;
                };
                let request = ConfigurationRead {
                    scope,
                    serial: self.configuration.serial,
                    sources: vec![(file, source.clone())],
                    document: true,
                };
                let effect = self
                    .projects
                    .request(ProjectOperation::ReadConfiguration(Box::new(request)));
                if matches!(effect, Effect::Project(_)) {
                    self.configuration.pending = Some(ConfigurationPending::Load {
                        target,
                        field,
                        intent,
                    });
                }
                effect
            }
        }
    }

    fn apply_configuration_intent(
        &mut self,
        target: ConfigurationTarget,
        index: u8,
        intent: ConfigurationIntent,
    ) -> Effect {
        let file = target.file();
        let Some(document) = self.workspace.document(file) else {
            return Effect::None;
        };
        let Some(snapshot) = document.configuration() else {
            return Effect::None;
        };
        let Some(field) = snapshot.fields.iter().find(|field| field.index == index) else {
            return Effect::None;
        };
        if !snapshot.confirmed
            || !configuration_field_supported(
                &document,
                self.workspace.edit_encoding(file),
                snapshot,
                field,
            )
        {
            return Effect::None;
        }
        if matches!(intent, ConfigurationIntent::Reveal) {
            let Some(value) = snapshot.secret(&document.text, index) else {
                return Effect::None;
            };
            self.configuration.secret = Some(SecretState {
                target,
                field: index,
                revealed: Some(value.into()),
                draft: None,
            });
            return Effect::Changed;
        }
        if self.configuration_target(file) != Some(target) || !self.configuration_editable(target) {
            return Effect::None;
        }
        let spec = &snapshot.file.fields()[usize::from(index)];
        let Some(raw) = document.text.get(field.range.clone()) else {
            return Effect::None;
        };
        let replacement = match intent {
            ConfigurationIntent::Value(value) if field.value == value => return Effect::None,
            ConfigurationIntent::Value(value) if spec.kind.parse(raw) == Some(field.value) => {
                spec.kind.encode(value)
            }
            ConfigurationIntent::Secret(value) => {
                snapshot.encode_secret(&document.text, index, &value)
            }
            _ => None,
        };
        let Some(text) = replacement else {
            self.session_notice(Key::ConfigurationInvalidValue);
            return Effect::Changed;
        };
        if text == raw {
            return Effect::None;
        }
        let Some(revision) = self.workspace.editor_buffer_view(file).map(|v| v.revision) else {
            return Effect::None;
        };
        let feedback = self.workspace.apply_configuration_scalar(
            EditorBatch {
                id: file,
                epoch: self.workspace.epoch(),
                generation: self.workspace.edit_generation(file),
                revision,
                commands: vec![
                    EditorInput::EndTyping,
                    EditorInput::ReplaceRange {
                        range: field.range.clone(),
                        text,
                    },
                ],
            },
            Instant::now(),
        );
        if let Some(error) = feedback.error {
            use crate::domain::editor_engine::EditError;
            self.session_notice(match error {
                EditError::InvalidText => Key::ProjectInvalidText,
                EditError::StaleRevision => Key::EditorInputInterrupted,
                _ => Key::EditorDocumentLimit,
            });
        }
        if feedback.changed || feedback.error.is_some() {
            self.focus_panel(PanelId::Configuration);
            self.session_changed();
            self.configuration.secret = None;
            Effect::Changed
        } else {
            Effect::None
        }
    }

    pub(super) fn configuration_worker_failed(&mut self) -> bool {
        if self.configuration.pending.take().is_none() {
            return false;
        }
        self.configuration.ready = true;
        self.configuration.secret = None;
        true
    }

    pub(super) fn complete_configuration_read(
        &mut self,
        result: ConfigurationReadResult,
    ) -> Effect {
        let Some(pending) = self.configuration.pending.take() else {
            return Effect::None;
        };
        if self.active_configuration_scope().as_ref() != Some(&result.request.scope)
            || self.configuration.serial != result.request.serial
            || !self.configuration_actions_allowed()
        {
            return Effect::Changed;
        }
        match pending {
            ConfigurationPending::Project if !result.request.document => {
                self.configuration.fields.clear();
                for (file, result) in result.files {
                    match result {
                        Ok(ConfigurationReadData::Projection(Some(projection))) => {
                            self.configuration.fields.insert(file, projection);
                        }
                        Err(error) => {
                            self.notify_project_failure(super::NotificationSource::Files, error)
                        }
                        _ => {}
                    }
                }
                self.configuration.ready = true;
                Effect::Changed
            }
            ConfigurationPending::Load {
                target,
                field,
                intent,
            } if result.request.document => {
                let file = target.file();
                if self.configuration_target(file) != Some(target) {
                    return Effect::Changed;
                }
                let Some((_, Ok(ConfigurationReadData::Document(document)))) = result
                    .files
                    .into_iter()
                    .find(|(candidate, _)| *candidate == file)
                else {
                    self.configuration.ready = false;
                    self.session_notice(Key::ConfigurationChanged);
                    return Effect::Changed;
                };
                let Some(projection) = document.configuration_projection() else {
                    self.configuration.fields.remove(&file);
                    self.session_notice(Key::ConfigurationChanged);
                    return Effect::Changed;
                };
                let matches = self
                    .configuration
                    .fields
                    .get(&file)
                    .is_some_and(|old| old.digest == projection.digest);
                if !matches {
                    self.configuration.serial = self.configuration.serial.wrapping_add(1);
                    self.configuration.fields.insert(file, projection);
                    self.configuration.secret = None;
                    self.session_notice(Key::ConfigurationChanged);
                    return Effect::Changed;
                }
                if matches!(intent, ConfigurationIntent::Reveal) {
                    if self.configuration_selected_group() == Some(ConfigurationGroup::Security) {
                        if let Some(value) =
                            projection.snapshot.secret(&document.preview.text, field)
                        {
                            self.configuration.secret = Some(SecretState {
                                target,
                                field,
                                revealed: Some(value.into()),
                                draft: None,
                            });
                        }
                    }
                    return Effect::Changed;
                }
                if !projection.editable
                    || !self.configuration_editable(target)
                    || !self
                        .workspace
                        .insert_configuration_document(file, *document)
                {
                    self.session_notice(Key::ConfigurationReadOnly);
                    return Effect::Changed;
                }
                self.configuration.fields.remove(&file);
                self.session_changed();
                let Some(current) = self.configuration_target(file) else {
                    return Effect::Changed;
                };
                self.apply_configuration_intent(current, field, intent)
            }
            _ => Effect::Changed,
        }
    }
}
