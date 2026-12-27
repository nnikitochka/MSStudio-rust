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
    pub prefix: String,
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
                let names = catalog_names(catalog.names, rule.lowercase());
                CompletionOutcome::Ready(CompletionItems {
                    range: context.range,
                    needs_colon: context.needs_colon,
                    names,
                    prefix: context.prefix,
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

fn catalog_names(mut names: Vec<String>, lowercase: bool) -> Vec<String> {
    names.retain(|name| !name.starts_with("LEGACY_"));
    if lowercase {
        for name in &mut names {
            name.make_ascii_lowercase();
        }
    }
    names
}

impl CompletionItems {
    /// Каталог получен от ядра ровно один раз за сеанс подсказки.
    pub fn matching_indices(&self) -> Vec<usize> {
        self.names
            .iter()
            .enumerate()
            .filter_map(|(index, name)| {
                name.get(..self.prefix.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(&self.prefix))
                    .then_some(index)
            })
            .collect()
    }
}

fn updated_key(
    before: &str,
    after: &str,
    range: Range<usize>,
    caret: usize,
) -> Option<(Range<usize>, String)> {
    // Доказываем, что изменения ограничены прежним ключом. Не строим новый
    // CST и не перечитываем JAR на каждую введённую букву.
    let leading = before.get(..range.start)?;
    let trailing = before.get(range.end..)?;
    let end = after.len().checked_sub(trailing.len())?;
    if end < range.start
        || caret < range.start
        || caret > end
        || !after.starts_with(leading)
        || !after.ends_with(trailing)
    {
        return None;
    }
    let key = after.get(range.start..end)?;
    if key.len() > 256 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    Some((range.start..end, after.get(range.start..caret)?.to_owned()))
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

    pub fn completion_snapshot(&self, target: &CompletionTarget) -> Option<TextSource> {
        if !self.completion_current(target) {
            return None;
        }
        Some(self.workspace.document(target.id)?.text)
    }

    pub fn refresh_completion(
        &self,
        old: &CompletionTarget,
        before: &TextSource,
        items: &mut CompletionItems,
    ) -> Option<CompletionTarget> {
        let target = self.completion_target()?;
        if target.id != old.id
            || target.epoch != old.epoch
            || target.generation != old.generation
            || target.project != old.project
            || target.binding != old.binding
        {
            return None;
        }
        let after = self.workspace.document(target.id)?.text;
        let (range, prefix) = updated_key(before, &after, items.range.clone(), target.caret)?;
        items.range = range;
        items.prefix = prefix;
        Some(target)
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
        let items = CompletionItems {
            names: catalog_names(values.clone(), true),
            range: 0..2,
            needs_colon: true,
            prefix: "BR".into(),
        };
        assert_eq!(items.names, ["brick", "bricks", "stone"]);
        assert_eq!(items.matching_indices(), [0, 1]);
        assert_eq!(catalog_names(values, false), ["BRICK", "BRICKS", "STONE"]);
    }
    #[test]
    fn only_key_edit_and_horizontal_caret_changes_keep_the_session() {
        let before = "items:\n  dia:\n    value: 1\n";
        let after = "items:\n  diam:\n    value: 1\n";
        assert_eq!(
            updated_key(before, after, 9..12, 13),
            Some((9..13, "diam".into()))
        );
        assert_eq!(
            updated_key(after, before, 9..13, 12),
            Some((9..12, "dia".into()))
        );
        assert_eq!(
            updated_key(before, before, 9..12, 10),
            Some((9..12, "d".into()))
        );
        assert_eq!(updated_key(before, after, 9..12, 3), None);
        assert_eq!(
            updated_key(before, "items:\n  diam:\n    value: 2\n", 9..12, 13),
            None
        );
        assert_eq!(
            updated_key(before, "items:\n  dia-:\n    value: 1\n", 9..12, 13),
            None
        );
    }
}
