use super::*;

#[cfg(any(target_os = "linux", windows))]
#[test]
fn name_dialog_create_rename_prefix_tabs_and_collision() {
    use crate::domain::projects::EntryKind;
    use crate::{
        localization::Key,
        presentation::{NameAction, NameModel},
    };
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("server");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("other.txt"), "keep").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("test").unwrap();
    let project = repo.add_root(&project.id(), "Game", &root).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    fn submit(state: &mut Presentation, repo: &ProjectRepository, name: &str) {
        state.dispatch_name(NameAction::Edit(name.into()));
        let effect = state.dispatch_name(NameAction::Submit);
        complete(state, repo, effect);
    }
    action(
        &mut state,
        &repo,
        Action::NewEntry(EntryKind::Directory, None),
    );
    assert!(matches!(
        state.name_model(),
        Some(NameModel::Editing { .. })
    ));
    submit(&mut state, &repo, "alpha");
    assert!(root.join("alpha").is_dir());
    let folder = state
        .model()
        .project
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.label.as_ref() == "alpha")
        .unwrap()
        .id;
    action(
        &mut state,
        &repo,
        Action::NewEntry(EntryKind::File, Some(folder)),
    );
    submit(&mut state, &repo, "x.txt");
    assert!(root.join("alpha/x.txt").is_file());
    let file = state
        .model()
        .project
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.label.as_ref() == "x.txt")
        .unwrap()
        .id;
    let TreeId::File(old) = file else {
        panic!("file")
    };
    action(&mut state, &repo, Action::ActivateTreeNode(file));
    assert!(state.model().editor.tabs.iter().any(|tab| tab.id == old));
    action(&mut state, &repo, Action::RenameEntry(file));
    submit(&mut state, &repo, "y.txt");
    assert!(root.join("alpha/y.txt").is_file());
    assert!(!root.join("alpha/x.txt").exists());
    let new = state
        .model()
        .editor
        .tabs
        .iter()
        .find(|tab| tab.name.as_ref() == "y.txt")
        .map(|tab| tab.id)
        .expect("retarget");
    assert_ne!(new, old);
    action(&mut state, &repo, Action::RenameEntry(folder));
    submit(&mut state, &repo, "beta");
    assert!(root.join("beta/y.txt").is_file());
    let model = state.model();
    let latest = model
        .editor
        .tabs
        .iter()
        .find(|tab| tab.name.as_ref() == "y.txt")
        .expect("folder retarget")
        .id;
    assert_ne!(latest, new);
    drop(model);
    action(&mut state, &repo, Action::NewEntry(EntryKind::File, None));
    submit(&mut state, &repo, "other.txt");
    assert!(matches!(
        state.name_model(),
        Some(NameModel::Editing {
            error: Some(Key::ProjectNameExists),
            ..
        })
    ));
    state.dispatch_name(NameAction::Cancel);
    assert_eq!(fs::read_to_string(root.join("other.txt")).unwrap(), "keep");
    let other = state
        .model()
        .project
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.label.as_ref() == "other.txt")
        .unwrap()
        .id;
    action(&mut state, &repo, Action::ActivateTreeNode(other));
    assert_eq!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "keep"
    );
    action(&mut state, &repo, Action::RenameEntry(other));
    fs::rename(root.join("other.txt"), root.join("kept.txt")).unwrap();
    fs::write(root.join("other.txt"), "replacement").unwrap();
    submit(&mut state, &repo, "new.txt");
    assert!(matches!(
        state.name_model(),
        Some(NameModel::Editing {
            error: Some(Key::ProjectNameChanged),
            ..
        })
    ));
    assert!(
        state.model().editor.document.is_none(),
        "must not retain old clean preview"
    );
    state.dispatch_name(NameAction::Cancel);
    let effect = state.request_active_deferred();
    complete(&mut state, &repo, effect);
    assert_eq!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "replacement"
    );
    assert_eq!(fs::read_to_string(root.join("kept.txt")).unwrap(), "keep");
    assert!(!root.join("new.txt").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn tree_menu_dispatches_exact_paths_and_external_outcome_for_each_root() {
    use crate::{
        localization::Key,
        presentation::{ExternalOpenTarget, FilePathKind, ProjectMenuEntry, project_row_menu},
    };

    let sandbox = Sandbox::new();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    for name in ["game", "proxy"] {
        let path = sandbox.0.join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("config.yml"), name).unwrap();
        repo.add_root(&project_id, name, &path).unwrap();
    }
    let project = repo.open(&project_id).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project_id));

    let mut previous_root_copy = None;
    for root in project.roots() {
        action(&mut state, &repo, Action::SelectRoot(root.id()));
        if let Some(copy) = previous_root_copy {
            assert_eq!(state.dispatch(copy), Effect::Changed);
            assert!(matches!(
                state.project_status(),
                Some((Key::ProjectRootBindingChanged, true))
            ));
            state.dispatch(Action::DismissProjectNotice);
        }
        let tree = state.model().project.unwrap();
        let [row] = tree.rows.as_slice() else {
            panic!("each build has one file");
        };
        let menu = project_row_menu(&state, row);
        let [
            ProjectMenuEntry::Submenu {
                children: new_items,
                enabled: true,
                ..
            },
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Command(cut_file),
            ProjectMenuEntry::Command(copy_file),
            ProjectMenuEntry::Submenu {
                label: Key::TreeCopyPathReference,
                enabled: true,
                children: paths,
            },
            ProjectMenuEntry::Command(paste_file),
            ProjectMenuEntry::Command(open),
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Command(rename),
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Command(delete),
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Submenu {
                enabled: true,
                children,
                ..
            },
        ] = menu.as_slice()
        else {
            panic!("IDEA order");
        };
        assert!(matches!(
            new_items.as_slice(),
            [ProjectMenuEntry::Command(file), ProjectMenuEntry::Command(folder)]
                if file.action == Action::NewEntry(crate::domain::projects::EntryKind::File, Some(row.id))
                    && folder.action == Action::NewEntry(crate::domain::projects::EntryKind::Directory, Some(row.id))
        ));
        assert_eq!(rename.action, Action::RenameEntry(row.id));
        assert_eq!(
            rename.shortcut,
            Some(msstudio_projects::keymap::ActionId::TreeRename)
        );
        assert!(delete.enabled && matches!(delete.action, Action::PrepareDelete(_)));
        assert_eq!(
            delete.shortcut,
            Some(msstudio_projects::keymap::ActionId::TreeDelete)
        );
        assert!(copy_file.enabled && matches!(copy_file.action, Action::CopyTreeFile(_)));
        assert!(matches!(
            cut_file.action,
            Action::PrepareTreeBatch(_, crate::presentation::BatchCommand::Cut)
        ));
        assert_eq!(
            copy_file.shortcut,
            Some(msstudio_projects::keymap::ActionId::TreeCopy)
        );
        assert!(!paste_file.enabled);
        assert_eq!(
            paste_file.shortcut,
            Some(msstudio_projects::keymap::ActionId::TreePaste)
        );
        assert_eq!(open.action, row.activate_action);
        let expected = root.path().join("config.yml");
        assert!(matches!(paths[2], ProjectMenuEntry::Separator));
        for (index, kind, expected_path) in [
            (0, FilePathKind::Absolute, expected.to_str().unwrap()),
            (1, FilePathKind::Name, "config.yml"),
            (3, FilePathKind::Relative, "config.yml"),
        ] {
            let ProjectMenuEntry::Preview { command, text } = &paths[index] else {
                panic!("копирование пути должно быть пунктом подменю");
            };
            assert!(
                matches!(command.action, Action::CopyTreeMenuPath(_, actual) if actual == kind)
            );
            assert_eq!(text, expected_path);
            assert!(command.enabled);
            assert_eq!(
                state.dispatch(command.action),
                Effect::Clipboard(expected_path.into())
            );
            previous_root_copy = Some(command.action);
        }
        for (entry, target) in children.iter().zip([
            ExternalOpenTarget::FileManager,
            ExternalOpenTarget::AssociatedApplication,
        ]) {
            let ProjectMenuEntry::Command(command) = entry else {
                panic!("команда открытия");
            };
            let Effect::OpenExternal(request) = state.dispatch(command.action) else {
                panic!("expected typed external operation");
            };
            assert_eq!(request.project, project_id);
            assert_eq!(request.source.root_id(), root.id());
            assert_eq!(
                request.source.relative_path(),
                std::path::Path::new("config.yml")
            );
            assert_eq!(state.dispatch(command.action), Effect::None);
            assert!(matches!(
                state.project_status(),
                Some((Key::ProjectOpeningExternal, false))
            ));
            assert!(matches!(
                project_row_menu(&state, row)
                    .into_iter()
                    .find(|entry| matches!(
                        entry,
                        ProjectMenuEntry::Submenu {
                            label: Key::TreeOpenIn,
                            ..
                        }
                    )),
                Some(ProjectMenuEntry::Submenu { enabled: false, .. })
            ));
            let result = execute_external_open(Ok(repo.clone()), request, |resolve, actual| {
                assert_eq!(resolve()?, expected.canonicalize().unwrap());
                assert_eq!(actual, target);
                match target {
                    ExternalOpenTarget::FileManager => Ok(ExternalOpenOutcome::RevealRequested),
                    ExternalOpenTarget::AssociatedApplication => {
                        Err(ExternalOpenError::HandlerFailed)
                    }
                }
            });
            state.complete_external_open(result);
            match target {
                ExternalOpenTarget::FileManager => assert!(matches!(
                    state.project_status(),
                    Some((Key::ProjectExternalRevealRequested, true))
                )),
                ExternalOpenTarget::AssociatedApplication => assert!(matches!(
                    state.project_status(),
                    Some((Key::ProjectExternalHandlerFailed, true))
                )),
            }
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn imported_tree_file_has_context_actions_and_external_completion_is_independent() {
    use crate::{
        localization::Key,
        presentation::{ExternalOpenTarget, FilePathKind},
    };

    let sandbox = Sandbox::new();
    let root_path = sandbox.0.join("server");
    fs::create_dir(&root_path).unwrap();
    fs::write(root_path.join("existing.yml"), "existing: true").unwrap();
    let source = sandbox.0.join("incoming.yml");
    fs::write(&source, "incoming: true").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let id = repo.create("test").unwrap().id();
    let project = repo.add_root(&id, "server", &root_path).unwrap();
    let root = project.roots()[0].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(id));

    let tree = state.model().project.unwrap();
    let TreeId::File(existing) = tree.rows[0].id else {
        panic!("expected existing file");
    };
    let target = state.import_target(tree.epoch, root, None).unwrap();
    let external = Action::OpenFileExternally(existing, ExternalOpenTarget::FileManager);
    assert!(matches!(state.dispatch(external), Effect::OpenExternal(_)));
    let import = state.import_dropped(target, vec![source.clone()]);
    assert!(matches!(
        import,
        Effect::Project(ProjectOperation::CheckImport { .. })
    ));
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectImportChecking, false))
    ));
    state.complete_external_open(Err(ExternalOpenError::HandlerFailed));
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectImportChecking, false))
    ));
    complete(&mut state, &repo, import);
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectExternalHandlerFailed, true))
    ));
    assert_eq!(
        state.dispatch(Action::DismissProjectNotice),
        Effect::Changed
    );

    let tree = state.model().project.unwrap();
    let incoming = tree
        .rows
        .iter()
        .find(|row| row.label.as_ref() == "incoming.yml")
        .unwrap();
    let TreeId::File(incoming) = incoming.id else {
        panic!("expected imported file");
    };
    let target = state.import_target(tree.epoch, root, None).unwrap();
    let expected = root_path.join("incoming.yml");
    assert_eq!(
        state.dispatch(Action::CopyFilePath(incoming, FilePathKind::Absolute)),
        Effect::Clipboard(expected.to_str().unwrap().into()),
    );
    let external = Action::OpenFileExternally(incoming, ExternalOpenTarget::FileManager);
    let Effect::OpenExternal(request) = state.dispatch(external) else {
        panic!("imported file must support external open");
    };
    let result = execute_external_open(Ok(repo.clone()), request, |resolve, _| {
        assert_eq!(resolve()?, expected.canonicalize().unwrap());
        Ok(ExternalOpenOutcome::RequestDispatched)
    });
    state.complete_external_open(result);

    let conflict = state.import_dropped(target, vec![source.clone()]);
    complete(&mut state, &repo, conflict);
    let conflict = state.import_conflict_model().unwrap();
    assert_eq!(conflict.count, 1);
    assert_eq!(state.dispatch(external), Effect::None);
    assert_eq!(state.dispatch(conflict.cancel), Effect::Changed);
    assert!(state.import_conflict_model().is_none());
    assert_eq!(fs::read(&source).unwrap(), fs::read(&expected).unwrap());
    assert!(matches!(state.dispatch(external), Effect::OpenExternal(_)));
}

#[cfg(unix)]
#[test]
fn copying_non_unicode_paths_does_not_replace_original_bytes() {
    use crate::{
        localization::Key,
        presentation::{FilePathKind, ProjectMenuEntry, project_row_menu},
    };
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let sandbox = Sandbox::new();
    let root = sandbox.0.join("server");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join(OsStr::from_bytes(b"config-\xff.yml")),
        "key: true",
    )
    .unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let id = repo.create("test").unwrap().id();
    repo.add_root(&id, "server", &root).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(id));
    let project = state.model().project.unwrap();
    let [row] = project.rows.as_slice() else {
        panic!("expected one file");
    };
    let TreeId::File(file) = row.id else {
        panic!("expected one file");
    };
    let menu = project_row_menu(&state, row);
    let Some(ProjectMenuEntry::Submenu { children, .. }) = menu.into_iter().find(|entry| {
        matches!(
            entry,
            ProjectMenuEntry::Submenu {
                label: Key::TreeCopyPathReference,
                ..
            }
        )
    }) else {
        panic!("отдельные команды выбора пути");
    };
    for choice in &children {
        if let ProjectMenuEntry::Preview { command, text } = choice {
            assert!(!command.enabled);
            assert!(text.contains("config-") && !text.contains('�'));
            assert_eq!(state.dispatch(command.action), Effect::Changed);
        }
    }
    for kind in [
        FilePathKind::Name,
        FilePathKind::Relative,
        FilePathKind::Absolute,
    ] {
        assert_eq!(
            state.dispatch(Action::CopyFilePath(file, kind)),
            Effect::Changed
        );
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectPathNotUnicode, true))
        ));
    }
}

#[cfg(unix)]
#[test]
fn external_launch_rejects_replaced_file_ancestor_and_root() {
    use crate::presentation::ExternalOpenTarget;
    use std::os::unix::fs::symlink;

    let sandbox = Sandbox::new();
    let root = sandbox.0.join("server");
    let nested = root.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let name = "config.yml";
    let file = nested.join(name);
    fs::write(&file, "actual").unwrap();
    let outside = sandbox.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join(name), "outside").unwrap();

    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let id = repo.create("test").unwrap().id();
    let project = repo.add_root(&id, "root", &root).unwrap();
    let request = || ExternalOpenRequest {
        project: id,
        binding: project.roots()[0].binding(),
        source: ProjectFileId::new(project.roots()[0].id(), PathBuf::from("nested").join(name)),
        target: ExternalOpenTarget::AssociatedApplication,
    };
    let assert_denied = || {
        assert_eq!(
            execute_external_open(Ok(repo.clone()), request(), |resolve, _| {
                let path = resolve()?;
                panic!("redirected file must not reach launcher: {path:?}")
            }),
            Err(ExternalOpenError::FileUnavailable)
        );
    };

    fs::remove_file(&file).unwrap();
    symlink(outside.join(name), &file).unwrap();
    assert_denied();
    fs::remove_file(&file).unwrap();
    fs::remove_dir(&nested).unwrap();
    symlink(&outside, &nested).unwrap();
    assert_denied();
    fs::remove_file(&nested).unwrap();
    fs::remove_dir(&root).unwrap();
    symlink(&outside, &root).unwrap();
    assert_denied();
}
