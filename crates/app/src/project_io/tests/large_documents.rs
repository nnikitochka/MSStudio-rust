use super::*;

#[cfg(windows)]
#[test]
fn windows_keeps_ordinary_v1_recovery_and_refuses_full_large_editing() {
    use crate::{localization::Key, presentation::LargePageAction};
    let f = EditingFixture::for_file("config.yml", "base");
    assert!(f.state.model().editor.document.unwrap().editable);
    let project = f.repo.open(&f.project_id).unwrap();
    let id = ProjectFileId::new(project.roots()[0].id(), "config.yml".into());
    assert_eq!(f.recovery.draft_lengths(&project, &id), Ok(None));
    f.recovery
        .record_draft(&project, &id, "base", "черновик", None)
        .unwrap();
    assert_eq!(
        f.recovery.draft_lengths(&project, &id),
        Ok(Some(("base".len(), "черновик".len())))
    );
    let oversized = "x".repeat(crate::domain::projects::MAX_FILE_BYTES as usize + 1);
    assert_eq!(
        f.recovery
            .check_full_edit_capacity(&project, &id, oversized.len(), oversized.len()),
        Err(ProjectError::SaveUnsupported)
    );
    assert_eq!(
        project.save_text(&id, "base", &oversized),
        Err(ProjectError::FileTooLarge)
    );
    assert_eq!(
        fs::read_to_string(f.root.join("config.yml")).unwrap(),
        "base"
    );
    assert_eq!(
        f.recovery
            .recover(&project, &id, Some("base"))
            .unwrap()
            .unwrap()
            .text,
        "черновик"
    );
    f.recovery
        .commit_draft(&project, &id, "base", "черновик")
        .unwrap();
    assert_eq!(
        fs::read_to_string(f.root.join("config.yml")).unwrap(),
        "черновик"
    );
    assert_eq!(f.recovery.draft_lengths(&project, &id), Ok(None));

    let mut f = EditingFixture::for_file("large.txt", &oversized);
    assert!(f.state.model().editor.large_text.unwrap().page.is_some());
    assert_eq!(
        f.state
            .dispatch(Action::PageLargeFile(f.file, LargePageAction::Full)),
        Effect::Changed,
    );
    assert!(f.state.large_dialog_model().is_none());
    let viewer = f.state.model().editor.large_text.unwrap();
    assert!(matches!(
        viewer.full_error,
        Some(Key::LargeTextFullUnavailable)
    ));
    assert!(viewer.page.is_some());
    assert_eq!(
        fs::read_to_string(f.root.join("large.txt")).unwrap(),
        oversized
    );
}

#[cfg(target_os = "linux")]
#[test]
fn large_window_navigation_is_passive_and_coalesces_latest_seek() {
    use crate::presentation::LargePageAction as P;
    let original = format!("{}\n", "x".repeat(1023)).repeat(2048);
    let mut f = EditingFixture::for_file("large.txt", &original);
    let model = f.state.model().editor.large_text.unwrap();
    let generation = model.stream_generation;
    let before = model.page.unwrap();
    let len = u16::try_from(before.text.len()).unwrap();
    let shift = Action::PageLargeFile(
        f.file,
        P::Shift {
            generation,
            window_start: before.offset,
            window_len: len,
            anchor: len - 8192,
            keep_start: len - 8192,
            keep_end: len,
            forward: true,
        },
    );
    let remember = |anchor| {
        Action::PageLargeFile(
            f.file,
            P::Remember {
                generation,
                window_start: before.offset,
                window_len: len,
                anchor,
            },
        )
    };
    // A wheel reversal during a passive read must not publish the
    // result around the now-stale anchor or move the actual viewport.
    assert_eq!(f.state.dispatch(remember(len - 8192)), Effect::None);
    assert_eq!(f.state.dispatch(shift), Effect::Changed);
    let reversing = f.state.take_large_read_request().unwrap();
    assert_eq!(f.state.dispatch(remember(0)), Effect::None);
    let result = read_large_window(Ok(f.repo.clone()), &reversing);
    assert!(f.state.complete_large_read(reversing, result));
    assert_eq!(
        f.state
            .model()
            .editor
            .large_text
            .unwrap()
            .page
            .unwrap()
            .offset,
        before.offset
    );
    assert_eq!(f.state.dispatch(remember(len - 8192)), Effect::None);
    assert_eq!(f.state.dispatch(shift), Effect::Changed);
    let pending = f.state.take_large_read_request().unwrap();
    // Another UI seek while the old read runs is replaceable intent,
    // not another project busy state or a second simultaneous worker.
    let seek = |byte| {
        Action::PageLargeFile(
            f.file,
            P::Seek {
                generation,
                byte,
                passive: false,
            },
        )
    };
    assert_eq!(f.state.dispatch(seek(100_000)), Effect::Changed);
    assert_eq!(
        f.state.dispatch(seek(original.len() as u64)),
        Effect::Changed
    );
    // Production controller does not take this until the passively
    // outstanding receiver completes. Its predecessor cannot publish.
    let old = read_large_window(Ok(f.repo.clone()), &pending);
    assert!(!f.state.complete_large_read(pending, old));
    let newest = f.state.take_large_read_request().unwrap();
    assert_eq!(
        newest.position,
        crate::domain::projects::LargeWindowPosition::Seek(original.len() as u64)
    );
    let result = read_large_window(Ok(f.repo.clone()), &newest);
    assert!(f.state.complete_large_read(newest, result));
    let tail = f.state.model().editor.large_text.unwrap().page.unwrap();
    assert!(tail.seek && tail.anchor == tail.total && tail.end == tail.total);
    assert_eq!(&*tail.text, &original[tail.offset as usize..]);
    // A stale local viewport action from the old window is ignored,
    // and a valid backward shift preserves the precise visible slice.
    assert_eq!(f.state.dispatch(shift), Effect::None);
    let len = u16::try_from(tail.text.len()).unwrap();
    let anchor = 8192;
    assert_eq!(
        f.state.dispatch(Action::PageLargeFile(
            f.file,
            P::Remember {
                generation,
                window_start: tail.offset,
                window_len: len,
                anchor,
            }
        )),
        Effect::None
    );
    action(
        &mut f.state,
        &f.repo,
        Action::PageLargeFile(
            f.file,
            P::Shift {
                generation,
                window_start: tail.offset,
                window_len: len,
                anchor,
                keep_start: 0,
                keep_end: anchor + 1024,
                forward: false,
            },
        ),
    );
    let back = f.state.model().editor.large_text.unwrap().page.unwrap();
    assert!(
        !back.seek
            && back.offset < tail.offset
            && back.end >= tail.offset + u64::from(anchor + 1024)
    );
    assert_eq!(
        &*back.text,
        &original[back.offset as usize..back.end as usize]
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("large.txt")).unwrap(),
        original
    );
}

#[cfg(target_os = "linux")]
#[test]
fn large_file_safe_view_full_consent_autosave_and_deferred_recovery() {
    use crate::presentation::{EditorInput as E, LargePageAction as P};
    // Ordinary LF text larger than the search/automatic editor limit.
    let original = format!("{}\n", "x".repeat(1023)).repeat(16_384);
    let mut f = EditingFixture::for_file("large.txt", &original);
    let path = f.root.join("large.txt");
    let page = f.state.model().editor.large_text.unwrap().page.unwrap();
    assert_eq!(page.offset, 0);
    assert!(page.end < page.total);
    assert!(f.state.model().editor.document.is_none());
    assert!(!f.state.model().editor.tabs[0].dirty);

    let generation = f
        .state
        .model()
        .editor
        .large_text
        .as_ref()
        .unwrap()
        .stream_generation;
    action(
        &mut f.state,
        &f.repo,
        Action::PageLargeFile(
            f.file,
            P::Seek {
                generation,
                byte: original.len() as u64,
                passive: false,
            },
        ),
    );
    let end = f.state.model().editor.large_text.unwrap().page.unwrap();
    assert_eq!(end.end, original.len() as u64);
    action(
        &mut f.state,
        &f.repo,
        Action::PageLargeFile(f.file, P::Full),
    );
    let first = f.state.large_dialog_model().unwrap();
    assert!(first.full_limit.unwrap() >= original.len());
    action(&mut f.state, &f.repo, first.cancel);
    assert!(f.state.model().editor.large_text.is_some());
    assert!(f.state.model().editor.document.is_none());
    action(
        &mut f.state,
        &f.repo,
        Action::PageLargeFile(f.file, P::Full),
    );
    let confirm = f.state.large_dialog_model().unwrap();
    assert_eq!(f.state.dispatch(first.confirm), Effect::None);
    let Effect::Project(op) = f.state.dispatch(confirm.confirm) else {
        panic!("confirmed full")
    };
    let result = execute_fixture(
        Ok(f.repo.clone()),
        Ok(f.recovery.clone()),
        Ok(TrashRepository::home_only(
            f.repo.storage_path().to_path_buf(),
        )),
        op,
    );
    f.state.complete_project(result);
    assert!(f.state.model().editor.large_text.is_none());
    assert!(f.state.model().editor.document.unwrap().editable);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let now = std::time::Instant::now();
    let input = editor_batch(&f.state, vec![E::Insert("ё".into())]);
    assert!(f.state.apply_editor_batch(input, now).text_changed);
    let updated = format!("ё{original}");
    let record = f.state.next_save(now, true).0.expect("large draft");
    assert_eq!(record.phase, SavePhase::Record);
    f.save(record).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let restored = f.fresh();
    let id = restored.active_file().unwrap();
    assert!(restored.deferred_tab(id).is_some_and(|tab| tab.recovery
        && tab.state
            == crate::workspace::DeferredState::Failed(
                crate::workspace::DeferredError::RecoveryLarge
            )));
    assert!(!restored.has_preview(id));
    assert!(restored.tab_has_pending_data(id));
    let commit = f.state.next_save(now, true).0.expect("large saved");
    assert_eq!(commit.phase, SavePhase::Commit);
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), updated);
    action(&mut f.state, &f.repo, Action::OpenEconomicFile(f.file));
    assert!(f.state.model().editor.large_text.is_some());
    assert!(f.state.model().editor.document.is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), updated);
}

#[cfg(target_os = "linux")]
#[test]
fn oversized_legacy_draft_never_becomes_an_ordinary_large_view() {
    let f = EditingFixture::for_file("large.txt", "base");
    let project = f.repo.open(&f.project_id).unwrap();
    let id = ProjectFileId::new(project.roots()[0].id(), "large.txt".into());
    f.recovery
        .record_draft(&project, &id, "base", "draft", None)
        .unwrap();
    let entry = fs::read_dir(f.recovery.storage_path())
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "draft"))
        .unwrap()
        .path();
    let mut stored: serde_json::Value = serde_json::from_slice(&fs::read(&entry).unwrap()).unwrap();
    stored["text"] =
        serde_json::Value::String("x".repeat(crate::domain::projects::MAX_FILE_BYTES as usize + 1));
    let corrupt = serde_json::to_vec(&stored).unwrap();
    fs::write(&entry, &corrupt).unwrap();
    fs::write(
        f.root.join("large.txt"),
        "z".repeat(crate::domain::projects::MAX_FILE_BYTES as usize + 1),
    )
    .unwrap();
    assert!(classify_file(&project, Ok(&f.recovery), &id, false).is_err());
    assert_eq!(fs::read(entry).unwrap(), corrupt);
}

#[cfg(target_os = "linux")]
#[test]
fn oversized_approval_cannot_authorize_replaced_file() {
    use crate::domain::projects::LARGE_TEXT_CONFIRM_BYTES;
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let path = root.join("huge.txt");
    fs::File::create(&path)
        .unwrap()
        .set_len(LARGE_TEXT_CONFIRM_BYTES + 1)
        .unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    repo.add_root(&project_id, "root", &root).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project_id));
    let TreeId::File(id) = state.model().project.unwrap().rows[0].id else {
        panic!("file")
    };
    action(&mut state, &repo, Action::OpenFile(id));
    let modal = state.large_dialog_model().expect("actual size consent");
    assert_eq!(modal.size, LARGE_TEXT_CONFIRM_BYTES + 1);
    assert!(state.model().editor.large_text.unwrap().page.is_none());
    action(&mut state, &repo, modal.cancel);
    assert!(state.model().editor.tabs.is_empty());
    action(&mut state, &repo, Action::OpenFile(id));
    let modal = state.large_dialog_model().unwrap();
    fs::write(&path, "replaced").unwrap();
    action(&mut state, &repo, modal.confirm);
    let large = state.model().editor.large_text.unwrap();
    assert!(large.page.is_none());
    assert!(matches!(
        large.error,
        Some(crate::localization::Key::LargeTextChanged)
    ));
    assert!(state.model().editor.document.is_none());
    assert_eq!(fs::read_to_string(path).unwrap(), "replaced");
}
