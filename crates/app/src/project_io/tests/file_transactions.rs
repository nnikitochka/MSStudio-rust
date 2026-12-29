use super::*;

#[cfg(target_os = "linux")]
#[test]
fn deletion_dispatch_modal_cancel_dirty_and_clean_tab_reconciliation() {
    use crate::{
        localization::Key,
        presentation::{DeleteDecision, ExternalOpenTarget, ProjectMenuEntry, project_row_menu},
    };
    let sandbox = Sandbox::new();
    let game = sandbox.0.join("game");
    let proxy = sandbox.0.join("proxy");
    fs::create_dir_all(game.join("folder")).unwrap();
    fs::create_dir(&proxy).unwrap();
    fs::write(game.join("same.txt"), "first").unwrap();
    fs::write(proxy.join("same.txt"), "other").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("Delete").unwrap();
    let project = repo.add_root(&project.id(), "Game", &game).unwrap();
    let project = repo.add_root(&project.id(), "Proxy", &proxy).unwrap();
    let game_id = project.roots()[0].id();
    let proxy_id = project.roots()[1].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let panel = state.model().project.unwrap();
    let folder = panel
        .rows
        .iter()
        .find(|row| matches!(row.id, TreeId::Folder(_)))
        .unwrap();
    assert!(project_row_menu(&state, folder).iter().any(|entry| matches!(entry, ProjectMenuEntry::Command(c) if matches!(c.action, Action::PrepareTreeBatch(_, crate::presentation::BatchCommand::Delete)))));
    let TreeId::File(first) = panel
        .rows
        .iter()
        .find(|row| row.label.as_ref() == "same.txt")
        .unwrap()
        .id
    else {
        panic!("expected a file")
    };
    let target = state.import_target(panel.epoch, game_id, None).unwrap();
    action(&mut state, &repo, Action::OpenFile(first));
    action(&mut state, &repo, Action::SelectRoot(proxy_id));
    let TreeId::File(other) = state.model().project.unwrap().rows[0].id else {
        panic!("expected other file")
    };
    action(&mut state, &repo, Action::OpenFile(other));
    action(&mut state, &repo, Action::SelectRoot(game_id));
    let effect = state.dispatch(Action::PrepareDelete(first));
    assert!(matches!(
        effect,
        Effect::Project(ProjectOperation::PrepareDelete(_))
    ));
    assert!(state.delete_progress().is_some());
    assert!(state.import_target(panel.epoch, game_id, None).is_none());
    assert_eq!(
        state.import_dropped(target.clone(), vec![proxy.join("same.txt")]),
        Effect::None
    );
    assert_eq!(state.dispatch(Action::ManageProjects), Effect::None);
    assert_eq!(
        state.dispatch(Action::OpenFileExternally(
            first,
            ExternalOpenTarget::FileManager
        )),
        Effect::None
    );
    assert_eq!(state.dispatch(Action::SelectRoot(proxy_id)), Effect::None);
    complete(&mut state, &repo, effect);
    let dialog = state.delete_dialog_model().unwrap();
    assert_eq!(dialog.path, "same.txt");
    assert_eq!(dialog.root, "Game");
    assert!(!repo.storage_path().join("Trash").exists());
    assert_eq!(state.dispatch(dialog.cancel), Effect::Changed);
    assert!(state.delete_dialog_model().is_none() && game.join("same.txt").exists());
    action(&mut state, &repo, Action::OpenFile(first));
    assert!(state.update_text(first, "draft edit".into(), std::time::Instant::now()));
    assert_eq!(
        state.dispatch(Action::PrepareDelete(first)),
        Effect::Changed
    );
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectDeleteHasDraft, true))
    ));
    let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
    // Нормальное автосохранение делает файл снова допустимым к удалению.
    for _ in 0..2 {
        let job = state.next_save(std::time::Instant::now(), true).0.unwrap();
        let result = execute_save(Ok(repo.clone()), Ok(recovery.clone()), job);
        assert_eq!(result.result, Ok(()));
        assert!(state.finish_save(result));
    }
    action(&mut state, &repo, Action::PrepareDelete(first));
    let dialog = state.delete_dialog_model().unwrap();
    let effect = state.dispatch(dialog.confirm);
    assert!(matches!(
        effect,
        Effect::Project(ProjectOperation::MoveToTrash { .. })
    ));
    assert!(state.delete_moving());
    assert_eq!(state.dispatch(Action::ManageProjects), Effect::None);
    assert_eq!(
        state.dispatch(Action::ResolveDelete(DeleteDecision::Cancel)),
        Effect::None
    );
    assert_eq!(
        state.dispatch(Action::Window(crate::presentation::WindowAction::Close)),
        Effect::None
    );
    complete(&mut state, &repo, effect);
    assert!(!game.join("same.txt").exists());
    assert_eq!(fs::read_to_string(proxy.join("same.txt")).unwrap(), "other");
    let tabs = state.model().editor.tabs;
    assert_eq!(tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [other]);
    assert!(
        state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .all(|row| row.label.as_ref() != "same.txt")
    );
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectFileTrashed, true))
    ));
    assert!(!state.delete_moving());
    let trash_files = repo.storage_path().join("Trash/files");
    let moved = fs::read_dir(trash_files)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::read_to_string(moved).unwrap(), "draft edit");
    assert_eq!(repo.open(&project.id()).unwrap(), project);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn internal_move_dispatch_cancel_commit_preserves_tab_order_and_other_root() {
    use crate::{
        localization::Key,
        presentation::{ExternalOpenTarget, MoveDecision, TreeMoveIntent},
    };
    let sandbox = Sandbox::new();
    let game = sandbox.0.join("game");
    let proxy = sandbox.0.join("proxy");
    fs::create_dir_all(game.join("dest")).unwrap();
    fs::create_dir(&proxy).unwrap();
    fs::write(game.join("same.txt"), "source").unwrap();
    fs::write(proxy.join("same.txt"), "other").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("Move").unwrap();
    let project = repo.add_root(&project.id(), "Game", &game).unwrap();
    let project = repo.add_root(&project.id(), "Proxy", &proxy).unwrap();
    let game_id = project.roots()[0].id();
    let proxy_id = project.roots()[1].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let panel = state.model().project.unwrap();
    let folder = panel
        .rows
        .iter()
        .find_map(|row| match row.id {
            TreeId::Folder(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let first = panel
        .rows
        .iter()
        .find_map(|row| match row.id {
            TreeId::File(id) => Some(id),
            _ => None,
        })
        .unwrap();
    action(&mut state, &repo, Action::OpenFile(first));
    action(&mut state, &repo, Action::SelectRoot(proxy_id));
    let TreeId::File(other) = state.model().project.unwrap().rows[0].id else {
        panic!("proxy file");
    };
    action(&mut state, &repo, Action::OpenFile(other));
    action(&mut state, &repo, Action::SelectRoot(game_id));
    action(&mut state, &repo, Action::OpenFile(first));
    let seed = state.tree_move_seed(first).unwrap();
    let intent = TreeMoveIntent {
        seed,
        folder: Some(folder),
    };
    assert!(!state.tree_move_target_valid(TreeMoveIntent { seed, folder: None }));
    let target = state.import_target(panel.epoch, game_id, None).unwrap();
    let effect = state.dispatch(Action::PrepareMove(intent));
    assert!(matches!(
        effect,
        Effect::Project(ProjectOperation::PrepareMove(_))
    ));
    assert!(state.move_progress().is_some());
    assert_eq!(state.dispatch(Action::ManageProjects), Effect::None);
    assert_eq!(state.dispatch(Action::SelectRoot(proxy_id)), Effect::None);
    assert_eq!(
        state.dispatch(Action::OpenFileExternally(
            first,
            ExternalOpenTarget::FileManager
        )),
        Effect::None
    );
    assert_eq!(
        state.import_dropped(target.clone(), vec![proxy.join("same.txt")]),
        Effect::None
    );
    assert!(state.import_target_current(&target));
    complete(&mut state, &repo, effect);
    let dialog = state.move_dialog_model().unwrap();
    assert_eq!(dialog.source, "same.txt");
    assert_eq!(
        dialog.destination,
        std::path::Path::new("dest")
            .join("same.txt")
            .to_str()
            .unwrap()
    );
    assert_eq!(state.dispatch(dialog.cancel), Effect::Changed);
    assert!(game.join("same.txt").exists() && !game.join("dest/same.txt").exists());

    assert!(state.update_text(first, "dirty text".into(), std::time::Instant::now()));
    assert_eq!(state.dispatch(Action::PrepareMove(intent)), Effect::Changed);
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectMoveHasDraft, true))
    ));
    let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
    for _ in 0..2 {
        let job = state.next_save(std::time::Instant::now(), true).0.unwrap();
        let result = execute_save(Ok(repo.clone()), Ok(recovery.clone()), job);
        assert_eq!(result.result, Ok(()));
        assert!(state.finish_save(result));
    }
    action(&mut state, &repo, Action::PrepareMove(intent));
    let dialog = state.move_dialog_model().unwrap();
    let effect = state.dispatch(dialog.confirm);
    assert!(matches!(
        effect,
        Effect::Project(ProjectOperation::MoveFile { .. })
    ));
    assert!(state.file_mutation_running());
    assert_eq!(
        state.dispatch(Action::ResolveMove(MoveDecision::Cancel)),
        Effect::None
    );
    assert_eq!(
        state.dispatch(Action::Window(crate::presentation::WindowAction::Close)),
        Effect::None
    );
    complete(&mut state, &repo, effect);
    assert!(!game.join("same.txt").exists());
    assert_eq!(
        fs::read_to_string(game.join("dest/same.txt")).unwrap(),
        "dirty text"
    );
    assert_eq!(fs::read_to_string(proxy.join("same.txt")).unwrap(), "other");
    assert!(state.tree_move_seed(first).is_none());
    let tabs = state.model().editor.tabs;
    assert_eq!(tabs.len(), 2);
    let moved = tabs[0].id;
    assert_ne!(moved, first);
    assert_eq!(tabs[1].id, other);
    assert!(tabs[0].selected);
    assert_eq!(
        state.dispatch(Action::CopyFilePath(
            moved,
            crate::presentation::FilePathKind::Absolute
        )),
        Effect::Clipboard(game.join("dest").join("same.txt").to_str().unwrap().into())
    );
    let load = state.request_active_deferred();
    complete(&mut state, &repo, load);
    assert!(state.model().editor.document.is_some());
    assert_eq!(repo.open(&project.id()).unwrap(), project);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn moved_root_during_confirmation_uses_existing_repair_state() {
    use crate::{localization::Key, presentation::TreeMoveIntent};
    let sandbox = Sandbox::new();
    let game = sandbox.0.join("game");
    fs::create_dir_all(game.join("dest")).unwrap();
    fs::write(game.join("x.txt"), "source").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("Move").unwrap();
    let project = repo.add_root(&project.id(), "Game", &game).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let panel = state.model().project.unwrap();
    let folder = panel
        .rows
        .iter()
        .find_map(|row| match row.id {
            TreeId::Folder(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let first = panel
        .rows
        .iter()
        .find_map(|row| match row.id {
            TreeId::File(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let seed = state.tree_move_seed(first).unwrap();
    action(
        &mut state,
        &repo,
        Action::PrepareMove(TreeMoveIntent {
            seed,
            folder: Some(folder),
        }),
    );
    let dialog = state.move_dialog_model().unwrap();
    let relocated = sandbox.0.join("relocated");
    fs::rename(&game, &relocated).unwrap();
    action(&mut state, &repo, dialog.confirm);
    assert!(matches!(
        state.model().project.unwrap().repair.unwrap().1.health,
        Some(Key::ProjectRootMissing)
    ));
    assert_eq!(
        fs::read_to_string(relocated.join("x.txt")).unwrap(),
        "source"
    );
    assert!(!relocated.join("dest/x.txt").exists());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn tree_copy_paste_cross_root_context_and_keyboard_share_internal_clipboard() {
    use crate::{
        localization::Key,
        presentation::{ProjectMenuEntry, project_background_menu, project_row_menu},
    };
    let sandbox = Sandbox::new();
    let game = sandbox.0.join("game");
    let proxy = sandbox.0.join("proxy");
    fs::create_dir_all(game.join("empty")).unwrap();
    fs::create_dir_all(proxy.join("folder")).unwrap();
    fs::write(game.join("same.txt"), "source").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("copy").unwrap();
    let project = repo.add_root(&project.id(), "Game", &game).unwrap();
    let project = repo.add_root(&project.id(), "Proxy", &proxy).unwrap();
    let proxy_id = project.roots()[1].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let panel = state.model().project.unwrap();
    let source = panel
        .rows
        .iter()
        .find(|row| row.label.as_ref() == "same.txt")
        .unwrap();
    let TreeId::File(source_id) = source.id else {
        panic!("source");
    };
    let empty = panel
        .rows
        .iter()
        .find(|row| row.label.as_ref() == "empty")
        .unwrap();
    let TreeId::Folder(empty_id) = empty.id else {
        panic!("folder");
    };
    action(&mut state, &repo, Action::OpenFile(source_id));
    action(&mut state, &repo, source.select_action);
    assert!(state.file_keyboard_focus());
    let keys = state.tree_clipboard_actions(true, false);
    assert_eq!(keys, [Action::CopyTreeFile(source_id)]);
    action(&mut state, &repo, keys[0]);
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectCopyReady, true))
    ));
    let commands = project_row_menu(&state, empty);
    let [
        ProjectMenuEntry::Submenu { .. },
        ProjectMenuEntry::Separator,
        ProjectMenuEntry::Command(cut),
        ProjectMenuEntry::Submenu {
            label: Key::TreeCopyPathReference,
            enabled: true,
            children: paths,
        },
        ProjectMenuEntry::Command(folder_paste),
        ProjectMenuEntry::Separator,
        ProjectMenuEntry::Command(rename),
        ProjectMenuEntry::Command(delete),
    ] = commands.as_slice()
    else {
        panic!("empty folder menu")
    };
    assert!(matches!(
        cut.action,
        Action::PrepareTreeBatch(_, crate::presentation::BatchCommand::Cut)
    ));
    assert!(matches!(
        delete.action,
        Action::PrepareTreeBatch(_, crate::presentation::BatchCommand::Delete)
    ));
    assert_eq!(rename.action, Action::RenameEntry(empty.id));
    assert_eq!(folder_paste.action, Action::PasteTreeFile(Some(empty.id)));
    let ProjectMenuEntry::Preview { command, text } = &paths[3] else {
        panic!("относительный путь папки");
    };
    assert_eq!(text, "empty");
    assert_eq!(
        state.dispatch(command.action),
        Effect::Clipboard("empty".into())
    );
    let paste = commands
        .iter()
        .find_map(|entry| match entry {
            ProjectMenuEntry::Command(c)
                if c.enabled
                    && c.action == Action::PasteTreeFile(Some(TreeId::Folder(empty_id))) =>
            {
                Some(c.action)
            }
            _ => None,
        })
        .expect("paste into empty folder");
    action(&mut state, &repo, paste);
    assert_eq!(
        fs::read_to_string(game.join("empty/same.txt")).unwrap(),
        "source"
    );
    assert_eq!(fs::read_to_string(game.join("same.txt")).unwrap(), "source");
    assert!(
        state
            .model()
            .editor
            .tabs
            .iter()
            .any(|tab| tab.id == source_id)
    );
    action(&mut state, &repo, Action::SelectRoot(proxy_id));
    let epoch = state.model().project.unwrap().epoch;
    action(
        &mut state,
        &repo,
        Action::ClearTreeSelection(crate::workspace::TreePanel::Files, proxy_id, epoch),
    );
    let root_menu = project_background_menu(&state, None).unwrap();
    let [
        ProjectMenuEntry::Submenu { .. },
        ProjectMenuEntry::Separator,
        ProjectMenuEntry::Command(paste),
    ] = root_menu.as_slice()
    else {
        panic!("root targets")
    };
    assert!(paste.enabled);
    assert_eq!(paste.action, Action::PasteTreeFile(None));
    action(&mut state, &repo, paste.action);
    assert_eq!(
        fs::read_to_string(proxy.join("same.txt")).unwrap(),
        "source"
    );
    let epoch = state.model().project.unwrap().epoch;
    action(
        &mut state,
        &repo,
        Action::ClearTreeSelection(crate::workspace::TreePanel::Files, proxy_id, epoch),
    );
    let keys = state.tree_clipboard_actions(false, true);
    action(&mut state, &repo, keys[0]);
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectCopyExists, true))
    ));
    assert_eq!(
        fs::read_to_string(proxy.join("same.txt")).unwrap(),
        "source"
    );
    assert_eq!(repo.open(&project.id()).unwrap(), project);
}

#[cfg(target_os = "linux")]
#[test]
fn tree_undo_modal_cancel_confirm_conflict_forget_and_import_barrier() {
    use crate::{
        localization::Key,
        presentation::{PanelId, UndoDecision},
    };
    let sandbox = Sandbox::new();
    let game = sandbox.0.join("game");
    fs::create_dir_all(game.join("dest")).unwrap();
    fs::write(game.join("x.txt"), "source").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("undo").unwrap();
    let project = repo.add_root(&project.id(), "Game", &game).unwrap();
    let root = project.roots()[0].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let panel = state.model().project.unwrap();
    let file = panel
        .rows
        .iter()
        .find_map(|r| match r.id {
            TreeId::File(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let folder = panel
        .rows
        .iter()
        .find_map(|r| match r.id {
            TreeId::Folder(id) => Some(id),
            _ => None,
        })
        .unwrap();
    action(
        &mut state,
        &repo,
        Action::SelectTreeNode(TreeId::File(file)),
    );
    action(&mut state, &repo, Action::CopyTreeFile(file));
    action(
        &mut state,
        &repo,
        Action::PasteTreeFile(Some(TreeId::Folder(folder))),
    );
    assert!(game.join("dest/x.txt").exists());
    action(&mut state, &repo, Action::FocusPanel(PanelId::Project));
    assert_eq!(state.dispatch(Action::UndoTreeFile), Effect::Changed);
    let dialog = state.undo_dialog_model().unwrap();
    assert_eq!(dialog.path, "dest/x.txt");
    assert!(dialog.error.is_none() && dialog.forget.is_none());
    assert_eq!(state.dispatch(Action::ManageProjects), Effect::None);
    assert!(state.import_target(panel.epoch, root, None).is_none());
    assert_eq!(state.dispatch(dialog.cancel), Effect::Changed);
    assert!(game.join("dest/x.txt").exists());
    state.dispatch(Action::UndoTreeFile);
    let dialog = state.undo_dialog_model().unwrap();
    let effect = state.dispatch(dialog.confirm);
    assert!(matches!(
        effect,
        Effect::Project(ProjectOperation::UndoFile(_))
    ));
    assert!(state.file_mutation_running());
    assert_eq!(
        state.dispatch(Action::Window(crate::presentation::WindowAction::Close)),
        Effect::None
    );
    complete(&mut state, &repo, effect);
    assert!(!game.join("dest/x.txt").exists());
    assert_eq!(fs::read_to_string(game.join("x.txt")).unwrap(), "source");
    assert_eq!(state.dispatch(Action::UndoTreeFile), Effect::Changed);
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectUndoEmpty, true))
    ));

    action(
        &mut state,
        &repo,
        Action::PasteTreeFile(Some(TreeId::Folder(folder))),
    );
    fs::write(game.join("dest/x.txt"), "external edit").unwrap();
    state.dispatch(Action::UndoTreeFile);
    let dialog = state.undo_dialog_model().unwrap();
    action(&mut state, &repo, dialog.confirm);
    let failed = state.undo_dialog_model().unwrap();
    assert!(matches!(failed.error, Some(Key::ProjectUndoChanged)));
    assert_eq!(
        fs::read_to_string(game.join("dest/x.txt")).unwrap(),
        "external edit"
    );
    assert_eq!(state.dispatch(failed.forget.unwrap()), Effect::Changed);
    assert!(state.undo_dialog_model().is_none());
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectUndoForgotten, true))
    ));

    fs::remove_file(game.join("dest/x.txt")).unwrap();
    action(
        &mut state,
        &repo,
        Action::PasteTreeFile(Some(TreeId::Folder(folder))),
    );
    let incoming = sandbox.0.join("external.txt");
    fs::write(&incoming, "import").unwrap();
    let target = state.import_target(panel.epoch, root, None).unwrap();
    let effect = state.import_dropped(target, vec![incoming]);
    complete(&mut state, &repo, effect);
    assert!(game.join("external.txt").exists());
    assert_eq!(state.dispatch(Action::UndoTreeFile), Effect::Changed);
    assert!(state.undo_dialog_model().is_none());
    assert!(matches!(
        state.project_status(),
        Some((Key::ProjectUndoEmpty, true))
    ));
    assert!(game.join("dest/x.txt").exists());
    assert_eq!(
        state.dispatch(Action::ResolveUndo(UndoDecision::Forget)),
        Effect::None
    );
}

#[cfg(target_os = "linux")]
#[test]
fn undo_refused_external_collision_refreshes_tree_and_missing_root_repairs() {
    use crate::{localization::Key, presentation::PanelId};
    let sandbox = Sandbox::new();
    let game = sandbox.0.join("game");
    fs::create_dir_all(game.join("dest")).unwrap();
    fs::write(game.join("x.txt"), "source").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("undo").unwrap();
    let project = repo.add_root(&project.id(), "Game", &game).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let initial = state.model().project.unwrap();
    let file = initial
        .rows
        .iter()
        .find_map(|r| match r.id {
            TreeId::File(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let folder = initial
        .rows
        .iter()
        .find_map(|r| match r.id {
            TreeId::Folder(id) => Some(id),
            _ => None,
        })
        .unwrap();
    action(
        &mut state,
        &repo,
        Action::SelectTreeNode(TreeId::File(file)),
    );
    action(&mut state, &repo, Action::PrepareDelete(file));
    let confirm = state.delete_dialog_model().unwrap().confirm;
    action(&mut state, &repo, confirm);
    assert!(!game.join("x.txt").exists());
    fs::write(game.join("x.txt"), "external").unwrap();
    action(&mut state, &repo, Action::FocusPanel(PanelId::Project));
    state.dispatch(Action::UndoTreeFile);
    let confirm = state.undo_dialog_model().unwrap().confirm;
    action(&mut state, &repo, confirm);
    let refused = state.undo_dialog_model().unwrap();
    assert!(matches!(refused.error, Some(Key::ProjectUndoExists)));
    state.dispatch(refused.cancel);
    assert!(
        state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .any(|r| r.label.as_ref() == "x.txt")
    );
    assert_eq!(fs::read_to_string(game.join("x.txt")).unwrap(), "external");
    let file = state
        .model()
        .project
        .unwrap()
        .rows
        .iter()
        .find_map(|r| match r.id {
            TreeId::File(id) => Some(id),
            _ => None,
        })
        .unwrap();
    action(&mut state, &repo, Action::CopyTreeFile(file));
    action(
        &mut state,
        &repo,
        Action::PasteTreeFile(Some(TreeId::Folder(folder))),
    );
    state.dispatch(Action::UndoTreeFile);
    let dialog = state.undo_dialog_model().unwrap();
    let moved = sandbox.0.join("relocated");
    fs::rename(&game, &moved).unwrap();
    action(&mut state, &repo, dialog.confirm);
    let refused = state.undo_dialog_model().unwrap();
    state.dispatch(refused.cancel);
    assert!(matches!(
        state.model().project.unwrap().repair.unwrap().1.health,
        Some(Key::ProjectRootMissing)
    ));
    assert_eq!(
        fs::read_to_string(moved.join("dest/x.txt")).unwrap(),
        "external"
    );
}
