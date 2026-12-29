use super::*;

#[test]
fn root_repair_dispatch_preserves_other_tabs_and_rejects_stale_drop() {
    use crate::localization::Key;
    let sandbox = Sandbox::new();
    let old = sandbox.0.join("old");
    let moved = sandbox.0.join("moved");
    let healthy = sandbox.0.join("healthy");
    let empty = sandbox.0.join("empty");
    for path in [&old, &healthy, &empty] {
        fs::create_dir(path).unwrap();
    }
    fs::write(old.join("same.yml"), "moved: true").unwrap();
    fs::write(healthy.join("same.yml"), "healthy: true").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let id = repo.create("Repair").unwrap().id();
    let project = repo.add_root(&id, "Moved", &old).unwrap();
    let root = project.roots()[0].id();
    let project = repo.add_root(&id, "Healthy", &healthy).unwrap();
    let other = project.roots()[1].id();
    let project = repo.add_root(&id, "Empty", &empty).unwrap();
    let empty_id = project.roots()[2].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(id));
    let old_panel = state.model().project.unwrap();
    let old_drop = state.import_target(old_panel.epoch, root, None).unwrap();
    let TreeId::File(old_file) = old_panel.rows[0].id else {
        panic!("expected file")
    };
    action(&mut state, &repo, Action::OpenFile(old_file));
    action(&mut state, &repo, Action::SelectRoot(other));
    let TreeId::File(other_file) = state.model().project.unwrap().rows[0].id else {
        panic!("expected file")
    };
    action(&mut state, &repo, Action::OpenFile(other_file));
    fs::rename(&old, &moved).unwrap();
    action(&mut state, &repo, Action::SelectRoot(root));
    action(&mut state, &repo, Action::RetryRoot(root));
    let repair = state.model().project.unwrap();
    assert!(repair.rows.is_empty());
    assert!(matches!(
        repair.repair.unwrap().1.health,
        Some(Key::ProjectRootMissing)
    ));
    assert!(state.import_target(repair.epoch, root, None).is_none());
    action(&mut state, &repo, Action::ChangeRootPath(root));
    project_action(&mut state, &repo, ProjectAction::Close);
    assert_eq!(repo.open(&id).unwrap(), project);
    action(&mut state, &repo, Action::ChangeRootPath(root));
    project_action(
        &mut state,
        &repo,
        ProjectAction::EditRootPath(healthy.to_string_lossy().into()),
    );
    project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
    assert!(matches!(
        state.project_manager_model().unwrap().notice,
        Some(Key::ProjectDuplicateRootPath)
    ));
    project_action(
        &mut state,
        &repo,
        ProjectAction::EditRootPath(moved.to_string_lossy().into()),
    );
    project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
    let panel = state.model().project.unwrap();
    assert!(panel.repair.is_none());
    assert_eq!(panel.root_revision, 1);
    let TreeId::File(new_file) = panel.rows[0].id else {
        panic!("expected file")
    };
    assert_ne!(new_file, old_file);
    assert_eq!(
        state
            .model()
            .editor
            .tabs
            .iter()
            .map(|tab| tab.id)
            .collect::<Vec<_>>(),
        [other_file]
    );
    assert_eq!(
        state.model().editor.document.unwrap().document.line(0),
        "healthy: true"
    );
    assert!(!state.import_target_current(&old_drop));
    assert_eq!(
        state.import_dropped(old_drop, vec![healthy.join("same.yml")]),
        Effect::None
    );
    action(&mut state, &repo, Action::OpenFile(new_file));
    assert_eq!(
        state.model().editor.document.unwrap().document.line(0),
        "moved: true"
    );
    action(&mut state, &repo, Action::RemoveServerRoot(root));
    project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
    assert_eq!(state.model().editor.tabs[0].id, other_file);
    action(&mut state, &repo, Action::SelectRoot(empty_id));
    let panel = state.model().project.unwrap();
    assert!(panel.rows.is_empty() && panel.repair.is_none());
    fs::rename(&empty, sandbox.0.join("removed-empty")).unwrap();
    action(&mut state, &repo, Action::RetryRoot(empty_id));
    assert!(state.model().project.unwrap().repair.is_some());
    action(&mut state, &repo, Action::RemoveServerRoot(empty_id));
    project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
    action(&mut state, &repo, Action::RemoveServerRoot(other));
    project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
    assert!(repo.open(&id).unwrap().roots().is_empty());
    assert!(state.model().toolbar.roots.is_empty());
    assert!(state.model().project.unwrap().root.is_none());
    assert!(state.model().editor.tabs.is_empty());
    assert_eq!(
        fs::read_to_string(moved.join("same.yml")).unwrap(),
        "moved: true"
    );
    assert_eq!(
        fs::read_to_string(healthy.join("same.yml")).unwrap(),
        "healthy: true"
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn stale_save_read_external_and_session_are_not_redirected_after_relink() {
    use crate::presentation::ExternalOpenTarget;
    use std::time::Instant;
    let sandbox = Sandbox::new();
    let old = sandbox.0.join("old");
    let new = sandbox.0.join("new");
    for dir in [&old, &new] {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("same.txt"), "same baseline").unwrap();
    }
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let id = repo.create("Repair").unwrap().id();
    let project = repo.add_root(&id, "Main", &old).unwrap();
    let root = project.roots()[0].id();
    let source = ProjectFileId::new(root, "same.txt".into());
    let journal = RecoveryRepository::new(sandbox.0.join("drafts"));
    let mut workspace = scan_project(&project);
    let file = workspace.file_ids()[0];
    assert!(workspace.accept_loaded_file(
        file,
        LoadedFile::Text(Box::new(LoadedDocument::new(
            "same baseline".into(),
            Ok(None),
            source.relative_path()
        )))
    ));
    let old_session = workspace.session_state().unwrap();
    let model = workspace.editor_buffer_view(file).unwrap();
    let revision = model.revision;
    let input = crate::presentation::EditorBatch {
        id: file,
        epoch: workspace.epoch(),
        generation: workspace.edit_generation(file),
        revision,
        commands: vec![crate::presentation::EditorInput::ReplaceRange {
            range: 0.."same baseline".len(),
            text: "new edit".into(),
        }],
    };
    assert!(
        workspace
            .apply_editor_batch(input, Instant::now())
            .text_changed
    );
    assert!(workspace.stale_exit_files(&[file]).is_none());
    let job = workspace.next_save(Instant::now(), true).0.unwrap();
    let linked = RootMaintenance::new(&repo, &journal)
        .relink(&project, root, &new)
        .unwrap();
    let result = execute_save(Ok(repo.clone()), Ok(journal.clone()), job);
    assert_eq!(result.result, Err(ProjectError::RootBindingChanged));
    assert!(workspace.finish_save(result));
    assert!(workspace.tab_has_pending_data(file));
    assert_eq!(workspace.document(file).unwrap().text.as_ref(), "new edit");
    assert_eq!(workspace.stale_exit_files(&[file]), Some(vec![file]));
    assert_eq!(
        workspace.stale_draft_text(file).as_deref(),
        Some("new edit")
    );
    assert!(journal.list(&linked).unwrap().is_empty());
    assert!(matches!(
        load_file(
            Ok(repo.clone()),
            Ok(journal.clone()),
            id,
            &source,
            &project.roots()[0].binding()
        ),
        Err(ImagePreviewError::Project(ProjectError::RootBindingChanged))
    ));
    let request = ExternalOpenRequest {
        project: id,
        source: source.clone(),
        binding: project.roots()[0].binding(),
        target: ExternalOpenTarget::FileManager,
    };
    assert_eq!(
        execute_external_open(Ok(repo.clone()), request, |resolve, _| {
            let _ = resolve()?;
            panic!("stale launch")
        }),
        Err(ExternalOpenError::FileUnavailable)
    );
    let mut fresh = scan_project(&linked);
    assert!(fresh.restore_session(&linked, &old_session, |_| panic!("stale session read")));
    assert!(fresh.open_files().is_empty());
    assert_eq!(
        fs::read_to_string(new.join("same.txt")).unwrap(),
        "same baseline"
    );
    assert_eq!(
        fs::read_to_string(old.join("same.txt")).unwrap(),
        "same baseline"
    );
}

#[test]
fn stale_add_rejects_catalog_change_without_retargeting_old_rows() {
    use crate::{
        localization::Key,
        presentation::{ExternalOpenTarget, FilePathKind},
    };
    let sandbox = Sandbox::new();
    let old = sandbox.0.join("old");
    let new = sandbox.0.join("new");
    let extra = sandbox.0.join("extra");
    for dir in [&old, &new, &extra] {
        fs::create_dir(dir).unwrap();
    }
    fs::write(old.join("same.txt"), "old").unwrap();
    fs::write(new.join("same.txt"), "new").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("Repair").unwrap();
    let project = repo.add_root(&project.id(), "Main", &old).unwrap();
    let root = project.roots()[0].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let TreeId::File(file) = state.model().project.unwrap().rows[0].id else {
        panic!("expected text")
    };
    let another = ProjectRepository::new(repo.storage_path().to_path_buf());
    let recovery = RecoveryRepository::new(sandbox.0.join("drafts"));
    let current = RootMaintenance::new(&another, &recovery)
        .relink(&project, root, &new)
        .unwrap();
    action(&mut state, &repo, Action::AddServerRoot);
    project_action(
        &mut state,
        &repo,
        ProjectAction::EditRootName("Extra".into()),
    );
    project_action(
        &mut state,
        &repo,
        ProjectAction::EditRootPath(extra.to_string_lossy().into()),
    );
    project_action(&mut state, &repo, ProjectAction::AddRoot);
    assert!(matches!(
        state.project_manager_model().unwrap().notice,
        Some(Key::ProjectRootBindingChanged)
    ));
    assert_eq!(repo.open(&project.id()).unwrap(), current);
    assert!(!extra.join(".msstudio").exists());
    project_action(&mut state, &repo, ProjectAction::Close);
    assert_eq!(
        state.dispatch(Action::CopyFilePath(file, FilePathKind::Absolute)),
        Effect::Clipboard(old.join("same.txt").to_string_lossy().into())
    );
    let Effect::OpenExternal(request) = state.dispatch(Action::OpenFileExternally(
        file,
        ExternalOpenTarget::FileManager,
    )) else {
        panic!("expected action")
    };
    assert_eq!(
        execute_external_open(Ok(repo.clone()), request, |resolve, _| {
            let _ = resolve()?;
            panic!("retargeted old row")
        }),
        Err(ExternalOpenError::FileUnavailable)
    );
}

#[test]
fn missing_file_does_not_mark_healthy_root_but_missing_root_does() {
    use crate::localization::Key;
    let sandbox = Sandbox::new();
    let dir = sandbox.0.join("server");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("first.txt"), "one").unwrap();
    fs::write(dir.join("second.txt"), "two").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("Repair").unwrap();
    let project = repo.add_root(&project.id(), "Main", &dir).unwrap();
    let root = project.roots()[0].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let panel = state.model().project.unwrap();
    let (TreeId::File(first), TreeId::File(second)) = (panel.rows[0].id, panel.rows[1].id) else {
        panic!("expected two files")
    };
    fs::remove_file(dir.join("first.txt")).unwrap();
    action(&mut state, &repo, Action::OpenFile(first));
    assert!(state.model().project.unwrap().repair.is_none());
    let stale_drop = state.import_target(panel.epoch, root, None).unwrap();
    fs::rename(&dir, sandbox.0.join("relocated")).unwrap();
    action(&mut state, &repo, Action::OpenFile(second));
    assert!(matches!(
        state.model().project.unwrap().repair.unwrap().1.health,
        Some(Key::ProjectRootMissing)
    ));
    assert!(!state.import_target_current(&stale_drop));
    fs::rename(sandbox.0.join("relocated"), &dir).unwrap();
    action(&mut state, &repo, Action::RetryRoot(root));
    let panel = state.model().project.unwrap();
    let target = state.import_target(panel.epoch, root, None).unwrap();
    fs::rename(&dir, sandbox.0.join("relocated")).unwrap();
    let incoming = sandbox.0.join("incoming.txt");
    fs::write(&incoming, "copy source").unwrap();
    let effect = state.import_dropped(target, vec![incoming.clone()]);
    complete(&mut state, &repo, effect);
    assert!(state.model().project.unwrap().repair.is_some());
    assert_eq!(fs::read_to_string(incoming).unwrap(), "copy source");
}
