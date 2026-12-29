use super::documents::{classify_file, execute_save, load_file};
use super::fixtures::*;
use super::*;
use crate::domain::{
    image_preview::ImagePreviewError,
    projects::{Project, ProjectFileId, RootMaintenance},
};
use crate::presentation::{RootChange, RootUpdate};
use crate::workspace::{LoadedDocument, LoadedFile, RestoredFile, SavePhase, Workspace};
use crate::{
    localization::Localization,
    presentation::{Action, Effect, Presentation, ProjectAction, SearchAction},
    workspace::{PreviewText, SyntaxAnalysis, SyntaxDiagnosticKind, SyntaxFormat, TreeId},
};
use std::fs;

fn scan_project(project: &Project) -> Workspace {
    let mut workspace = Workspace::for_project(project);
    for root in project.roots() {
        let tree = if workspace.can_index_root() {
            project.scan_root(&root.id()).map(Some)
        } else {
            project.check_root(&root.id()).map(|()| None)
        };
        workspace.append_root(
            root,
            tree.as_ref()
                .map(|tree| tree.as_ref())
                .map_err(|error| *error),
            false,
        );
    }
    workspace
}

#[cfg(any(target_os = "linux", windows))]
fn editor_batch(
    state: &Presentation,
    commands: Vec<crate::presentation::EditorInput>,
) -> crate::presentation::EditorBatch {
    let doc = state.model().editor.document.expect("тестовый файл");
    crate::presentation::EditorBatch {
        id: doc.id,
        epoch: doc.epoch,
        generation: doc.generation,
        revision: doc
            .editor_buffer
            .expect("текстовый буфер загружен")
            .revision,
        commands,
    }
}

fn assert_build_files(root: &std::path::Path, files: &[&str]) {
    let names = |path: &std::path::Path| {
        let mut names: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort_unstable();
        names
    };
    let mut expected = files.to_vec();
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        expected.push(".msstudio");
        assert_eq!(
            names(&root.join(".msstudio")),
            ["artifacts.json", "artifacts.lock"]
        );
    }
    expected.sort_unstable();
    assert_eq!(names(root), expected);
}

mod analysis_and_recovery;
mod artifacts_and_plugins;
mod binary_previews;
mod cache_and_sessions;
mod configuration;
mod file_navigation;
mod file_transactions;
mod large_documents;
mod launch_and_open;
mod root_reconciliation;
mod text_editing;
mod tree_selection;
