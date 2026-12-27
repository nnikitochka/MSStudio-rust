//! Модель правой панели. Действия направляются только в открытый
//! канонический редактор; у формы нет собственного файлового writer.
use std::time::Instant;

use super::{Action, EditorBatch, EditorInput, Effect, FocusTarget, PanelId, Presentation};
use crate::{
    domain::{editor_engine::Revision, projects::ServerRootId},
    localization::Key,
    workspace::{EditStatus, FileId},
};

pub use crate::configuration::{
    ConfigurationFieldSpec, ConfigurationFile, ConfigurationValue, ConfigurationValueKind,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ConfigurationTarget {
    // FileId уже привязан к пути и сборке в пространстве эпохи.
    // Повторно проверяем registered_file и активную сборку при исполнении.
    pub file: FileId,
    pub epoch: u64,
    pub generation: u64,
    pub revision: Revision,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ConfigurationChange {
    pub target: ConfigurationTarget,
    edit: ConfigurationEdit,
}

/// Индекс поля и его типизированное значение — одна компактная операция.
/// Не увеличиваем размер общего Action/строк деревьев из-за редкой формы.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ConfigurationEdit {
    Bool { field: u8, value: bool },
    Integer { field: u8, value: i32 },
    Choice { field: u8, value: u8 },
}

impl ConfigurationChange {
    pub fn new(target: ConfigurationTarget, field: u8, value: ConfigurationValue) -> Self {
        let edit = match value {
            ConfigurationValue::Bool(value) => ConfigurationEdit::Bool { field, value },
            ConfigurationValue::Integer(value) => ConfigurationEdit::Integer { field, value },
            ConfigurationValue::Choice(value) => ConfigurationEdit::Choice { field, value },
        };
        Self { target, edit }
    }
}

impl ConfigurationEdit {
    fn field_and_value(self) -> (u8, ConfigurationValue) {
        match self {
            Self::Bool { field, value } => (field, ConfigurationValue::Bool(value)),
            Self::Integer { field, value } => (field, ConfigurationValue::Integer(value)),
            Self::Choice { field, value } => (field, ConfigurationValue::Choice(value)),
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<ConfigurationChange>() <= 48);

pub struct ConfigurationFileRow {
    pub kind: ConfigurationFile,
    pub selected: bool,
    pub action: Action,
}

pub struct ConfigurationFieldRow {
    pub index: u8,
    pub value: ConfigurationValue,
}

pub struct ConfigurationDocumentModel {
    pub kind: ConfigurationFile,
    pub file: FileId,
    pub target: Option<ConfigurationTarget>,
    pub fields: Vec<ConfigurationFieldRow>,
    pub notice: Option<Key>,
}

pub struct ConfigurationModel {
    pub active: bool,
    pub root: Option<ServerRootId>,
    pub root_name: Option<String>,
    pub files: Vec<ConfigurationFileRow>,
    pub document: Option<ConfigurationDocumentModel>,
    pub notice: Option<Key>,
    pub opening: bool,
}

impl Presentation {
    fn configuration_target(&self, file: FileId) -> Option<ConfigurationTarget> {
        if self.project_busy()
            || self.project_is_modal()
            || self.show_menu
            || self.search.is_some()
            || self.switcher.is_some()
            || self.log_active()
            || !self.panel_visible(PanelId::Configuration)
            || self.workspace.active_file() != Some(file)
            || !matches!(
                self.workspace.edit_status(file),
                EditStatus::Clean | EditStatus::Pending | EditStatus::Recovered
            )
            || !self.workspace.can_edit(file)
        {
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
        let document = self.workspace.document(file)?;
        if document
            .configuration()
            .is_none_or(|snapshot| !snapshot.confirmed || snapshot.file != kind)
        {
            return None;
        }
        Some(ConfigurationTarget {
            file,
            epoch: self.workspace.epoch(),
            generation: self.workspace.edit_generation(file),
            revision: self.workspace.editor_buffer_view(file)?.revision,
        })
    }

    fn configuration_field_supported(
        &self,
        file: FileId,
        document: &crate::workspace::PreviewText,
        snapshot: &crate::configuration::ConfigurationSnapshot,
        field: &crate::configuration::ConfigurationField,
    ) -> bool {
        use crate::workspace::TextEncoding;
        if snapshot.file != ConfigurationFile::ServerProperties
            || !matches!(
                self.workspace.edit_encoding(file),
                Some(TextEncoding::Lf { bom: true } | TextEncoding::Crlf { bom: true })
            )
        {
            return true;
        }
        let first = document.line_range(0);
        // Java Properties.load может счесть BOM частью ключа первой
        // строки, включая комментарий; последующие независимые строки
        // остаются доказанными только без продолжения первой строки.
        let odd_slash = document.text[first.clone()]
            .bytes()
            .rev()
            .take_while(|&b| b == b'\\')
            .count()
            % 2
            == 1;
        !odd_slash && field.range.start > first.end
    }

    pub(super) fn configuration_model(&self) -> ConfigurationModel {
        let root = self.workspace.active_root();
        let root_name = self
            .projects
            .active_project()
            .and_then(|project| project.roots().iter().find(|r| Some(r.id()) == root))
            .map(|root| root.name().to_owned());
        let current = (!self.log_active())
            .then(|| self.workspace.active_file())
            .flatten();
        let mut selected = None;
        let files = root.map_or_else(Vec::new, |root| {
            ConfigurationFile::ALL
                .into_iter()
                .zip(self.workspace.configuration_files(root))
                .filter_map(|(kind, id)| {
                    let file = id?;
                    let active = Some(file) == current;
                    if active {
                        selected = Some((file, kind));
                    }
                    Some(ConfigurationFileRow {
                        kind,
                        selected: active,
                        action: Action::OpenConfiguration(file, root, self.workspace.epoch()),
                    })
                })
                .collect()
        });
        let document = selected.map(|(file, kind)| {
            let target = self.configuration_target(file);
            let preview = self.workspace.document(file);
            let snapshot = preview
                .as_ref()
                .and_then(|doc| doc.configuration())
                .filter(|snapshot| snapshot.file == kind);
            let fields: Vec<_> = snapshot.map_or_else(Vec::new, |snapshot| {
                snapshot
                    .fields
                    .iter()
                    .filter(|field| {
                        preview.as_ref().is_some_and(|doc| {
                            self.configuration_field_supported(file, doc, snapshot, field)
                        })
                    })
                    .map(|field| ConfigurationFieldRow {
                        index: field.index,
                        value: field.value,
                    })
                    .collect()
            });
            let notice = if target.is_some() && !fields.is_empty() {
                None
            } else if self.project_busy() || self.workspace.waits_for_preview_analysis(file) {
                Some(Key::ConfigurationUpdating)
            } else if fields.is_empty() {
                Some(Key::ConfigurationNoFields)
            } else {
                Some(Key::ConfigurationReadOnly)
            };
            ConfigurationDocumentModel {
                kind,
                file,
                target,
                fields,
                notice,
            }
        });
        let notice = if files.is_empty() {
            if root.is_some_and(|id| {
                self.workspace.root_health(id) == Some(crate::workspace::RootHealth::Pending)
            }) {
                Some(Key::ConfigurationUpdating)
            } else {
                Some(Key::ConfigurationNoFiles)
            }
        } else if document.is_none() {
            Some(Key::ConfigurationChooseFile)
        } else {
            None
        };
        ConfigurationModel {
            active: self.focus == FocusTarget::Panel(PanelId::Configuration),
            root,
            root_name,
            files,
            document,
            notice,
            opening: self.project_busy(),
        }
    }

    pub(super) fn open_configuration(
        &mut self,
        file: FileId,
        root: ServerRootId,
        epoch: u64,
    ) -> Effect {
        if !self.panel_visible(PanelId::Configuration)
            || self.workspace.active_root() != Some(root)
            || self.workspace.epoch() != epoch
            || !self
                .workspace
                .configuration_files(root)
                .contains(&Some(file))
        {
            return Effect::None;
        }
        // Открытые документы сохраняют историю, черновик и текущую позицию.
        // Остальные читаются штатной задачей ReadFile.
        self.open_file(file)
    }

    pub(super) fn change_configuration(&mut self, change: ConfigurationChange) -> Effect {
        let target = change.target;
        if self.configuration_target(target.file) != Some(target) {
            return Effect::None;
        }
        let Some(document) = self.workspace.document(target.file) else {
            return Effect::None;
        };
        let Some(snapshot) = document.configuration() else {
            return Effect::None;
        };
        let (index, value) = change.edit.field_and_value();
        let Some(field) = snapshot.fields.iter().find(|field| field.index == index) else {
            return Effect::None;
        };
        let spec = &snapshot.file.fields()[usize::from(field.index)];
        let Some(text) = spec.kind.encode(value) else {
            return Effect::None;
        };
        if value == field.value
            || !self.configuration_field_supported(target.file, &document, snapshot, field)
            || document
                .text
                .get(field.range.clone())
                .and_then(|raw| spec.kind.parse(raw))
                != Some(field.value)
        {
            return Effect::None;
        }
        let range = field.range.clone();
        let feedback = self.apply_editor_batch(
            EditorBatch {
                id: target.file,
                epoch: target.epoch,
                generation: target.generation,
                revision: target.revision,
                commands: vec![
                    EditorInput::EndTyping,
                    EditorInput::ReplaceRange { range, text },
                ],
            },
            Instant::now(),
        );
        if feedback.changed || feedback.error.is_some() {
            self.focus_panel(PanelId::Configuration);
            Effect::Changed
        } else {
            Effect::None
        }
    }
}
