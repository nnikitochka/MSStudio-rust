//! Контекстная подсказка ключа YAML. Запрос привязан к документу, ревизии и корню.
use std::{ops::Range, path::PathBuf};

use super::{EditorBatch, EditorInput, Presentation};
use crate::{
    domain::{
        editor_engine::Revision,
        project_files::FileKind,
        projects::{MaterialCatalog, MaterialError, ProjectId, ProjectRepository, RootBinding},
        yaml,
    },
    localization::Key,
    workspace::{FileId, TextSource},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletionTarget {
    pub id: FileId,
    pub epoch: u64,
    pub generation: u64,
    pub revision: Revision,
    pub caret: usize,
    project: ProjectId,
    binding: RootBinding,
}

pub struct CompletionRequest {
    pub target: CompletionTarget,
    relative: PathBuf,
    text: TextSource,
}

pub struct CompletionItems {
    pub range: Range<usize>,
    pub needs_colon: bool,
    pub names: Vec<String>,
}

pub enum CompletionOutcome {
    NoContext,
    Unavailable(Key),
    Ready(CompletionItems),
}

impl CompletionTarget {
    pub fn edit(&self, range: Range<usize>, text: String) -> EditorBatch {
        EditorBatch {
            id: self.id,
            epoch: self.epoch,
            generation: self.generation,
            revision: self.revision,
            commands: vec![EditorInput::ReplaceRange { range, text }],
        }
    }
}

impl CompletionRequest {
    /// Вызывается только фоновым IO. Используем тот же проверяющий JAR
    /// сервис, что существующий справочник материалов, без запуска Java.
    pub(crate) fn resolve(
        self,
        repository: Result<ProjectRepository, crate::domain::projects::ProjectError>,
    ) -> CompletionOutcome {
        let Some(manifest) =
            crate::extensions::installed().and_then(|registry| registry.matching(&self.relative))
        else {
            return CompletionOutcome::NoContext;
        };
        let Some(context) = yaml::key_completion_context(&self.text, self.target.caret) else {
            return CompletionOutcome::NoContext;
        };
        let Some(rule) = manifest.key_completion(&context.mapping_path) else {
            return CompletionOutcome::NoContext;
        };
        let result = repository.map_err(MaterialError::Project).and_then(|repo| {
            MaterialCatalog::load_from_core(&repo, self.target.project, &self.target.binding)
        });
        match result {
            Ok(catalog) => {
                let names = matching_names(catalog.names, &context.prefix, rule.lowercase());
                CompletionOutcome::Ready(CompletionItems {
                    range: context.range,
                    needs_colon: context.needs_colon,
                    names,
                })
            }
            Err(error) => CompletionOutcome::Unavailable(match error {
                MaterialError::Project(_) => Key::ProjectIoError,
                MaterialError::UnrecognizedCore => Key::MaterialsUnknownCore,
                MaterialError::UnsupportedCore => Key::MaterialsUnsupportedCore,
                MaterialError::NoSource => Key::MaterialsNoSource,
                MaterialError::InvalidSource => Key::MaterialsInvalidSource,
                MaterialError::Ambiguous => Key::MaterialsAmbiguous,
            }),
        }
    }
}

fn matching_names(mut names: Vec<String>, prefix: &str, lowercase: bool) -> Vec<String> {
    let prefix = prefix.to_ascii_uppercase();
    names.retain(|name| !name.starts_with("LEGACY_") && name.starts_with(&prefix));
    if lowercase {
        for name in &mut names {
            name.make_ascii_lowercase();
        }
    }
    names
}

impl Presentation {
    fn completion_target(&self) -> Option<CompletionTarget> {
        let (target, editable) = self.editor_input_target()?;
        if !editable {
            return None;
        }
        let view = self.workspace.editor_buffer_view(target.id)?;
        if view.primary.anchor != view.primary.head {
            return None;
        }
        let (project, root, source) = self.registered_file(target.id)?;
        if FileKind::from_path(source.relative_path()) != FileKind::Yaml {
            return None;
        }
        Some(CompletionTarget {
            id: target.id,
            epoch: target.epoch,
            generation: target.generation,
            revision: target.revision,
            caret: view.displayed_caret,
            project: project.id(),
            binding: root.binding(),
        })
    }

    #[cfg(feature = "test-support")]
    pub fn completion_target_for_test(&self) -> Option<CompletionTarget> {
        self.completion_target()
    }

    pub fn completion_request(&self) -> Option<CompletionRequest> {
        let target = self.completion_target()?;
        let (_, _, source) = self.registered_file(target.id)?;
        crate::extensions::installed()?.matching(source.relative_path())?;
        let text = self.workspace.document(target.id)?.text;
        Some(CompletionRequest {
            target,
            relative: source.relative_path().to_path_buf(),
            text,
        })
    }

    pub fn completion_current(&self, target: &CompletionTarget) -> bool {
        self.completion_target().as_ref() == Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_names_come_from_catalog_and_filter_on_prefix() {
        let values = ["BRICK", "BRICKS", "LEGACY_BRICK", "STONE"]
            .map(str::to_owned)
            .to_vec();
        assert_eq!(
            matching_names(values.clone(), "br", true),
            ["brick", "bricks"]
        );
        assert_eq!(
            matching_names(values, "", false),
            ["BRICK", "BRICKS", "STONE"]
        );
    }
}
