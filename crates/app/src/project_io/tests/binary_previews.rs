use super::*;

#[test]
fn image_tabs_release_pixels_and_restore_lazily_beside_text() {
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let png = include_bytes!("../../../../codecs/src/image_preview/fixtures/alpha.png");
    let jpeg = include_bytes!("../../../../codecs/src/image_preview/fixtures/solid.jpg");
    fs::write(root.join("texture"), png).unwrap();
    fs::write(root.join("photo.jpg"), jpeg).unwrap();
    fs::write(root.join("notes.png"), "BMобычный текст\n").unwrap();
    fs::write(root.join("broken.png"), &png[..18]).unwrap();
    let mut huge = png.to_vec();
    huge[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    fs::write(root.join("huge.png"), &huge).unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    repo.add_root(&project_id, "root", &root).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project_id));
    let file = |state: &Presentation, name: &str| {
        state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) if row.label.as_ref() == name => Some(id),
                _ => None,
            })
            .unwrap()
    };
    let texture = file(&state, "texture");
    let photo = file(&state, "photo.jpg");
    let notes = file(&state, "notes.png");
    let broken = file(&state, "broken.png");
    let huge = file(&state, "huge.png");
    action(&mut state, &repo, Action::OpenFile(texture));
    let model = state.model();
    assert_eq!(model.status.image_dimensions, Some((3, 2)));
    assert!(model.status.image_view && model.status.caret.is_none());
    assert!(model.editor.document.is_none());
    assert!(state.next_save(std::time::Instant::now(), true).0.is_none());
    let weak = std::sync::Arc::downgrade(model.editor.image.unwrap().data.as_ref().unwrap());
    // Переход к JPEG освобождает RGBA предыдущей вкладки, саму вкладку оставляет.
    action(&mut state, &repo, Action::OpenFile(photo));
    assert!(weak.upgrade().is_none());
    assert_eq!(state.model().status.image_dimensions, Some((16, 16)));
    action(&mut state, &repo, Action::OpenFile(notes));
    assert_eq!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "BMобычный текст\n"
    );
    assert!(!state.model().status.image_view);
    for id in [broken, huge] {
        action(&mut state, &repo, Action::OpenFile(id));
        assert_eq!(state.model().editor.tabs.len(), 3);
        assert!(state.project_status().is_some());
    }
    action(&mut state, &repo, Action::OpenFile(texture));
    assert!(state.model().editor.image.unwrap().data.is_none());
    let effect = state.request_active_image();
    complete(&mut state, &repo, effect);
    assert_eq!(state.model().status.image_dimensions, Some((3, 2)));
    let mut restored = Presentation::new(Localization::russian());
    let effect = restored.load_session(state.session_snapshot(Default::default()));
    complete(&mut restored, &repo, effect);
    assert_eq!(restored.model().editor.tabs.len(), 3);
    // Сессия содержит только идентификаторы вкладок, а не пиксели.
    assert!(restored.model().editor.image.unwrap().data.is_none());
    let effect = restored.request_active_image();
    assert!(matches!(
        effect,
        Effect::Project(ProjectOperation::LoadImage { .. })
    ));
    complete(&mut restored, &repo, effect);
    assert_eq!(restored.model().status.image_dimensions, Some((3, 2)));
    let photo = file(&restored, "photo.jpg");
    // Неактивная вкладка при восстановлении не читалась вообще:
    // первая активация проверяет формат и загружает пиксели одним запросом.
    let loading = restored.dispatch(Action::OpenFile(photo));
    assert!(matches!(
        loading,
        Effect::Project(ProjectOperation::ReadFile { .. })
    ));
    // Даже уже декодированный поздний ответ не восстанавливает закрытую вкладку.
    action(&mut restored, &repo, Action::CloseFile(photo));
    complete(&mut restored, &repo, loading);
    assert!(
        restored
            .model()
            .editor
            .tabs
            .iter()
            .all(|tab| tab.id != photo)
    );
    assert!(
        restored
            .next_save(std::time::Instant::now(), true)
            .0
            .is_none()
    );
    assert_eq!(fs::read(root.join("texture")).unwrap(), png);
    assert_eq!(fs::read(root.join("photo.jpg")).unwrap(), jpeg);
}

#[test]
fn nbt_tabs_follow_real_open_route_and_release_inactive_snapshot() {
    use crate::localization::Key;
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let raw = [10, 0, 0, 3, 0, 1, b'x', 0, 0, 0, 42, 0];
    fs::write(root.join("level.dat"), raw).unwrap();
    fs::write(root.join("notes.dat"), "\nordinary text\n").unwrap();
    fs::write(root.join("broken.dat"), b"\x1f\x8b\x00\xff").unwrap();
    fs::write(root.join("broken.nbt"), [10, 0, 0]).unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    repo.add_root(&project_id, "root", &root).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project_id));
    let file = |state: &Presentation, name: &str| {
        state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) if row.label.as_ref() == name => Some(id),
                _ => None,
            })
            .unwrap()
    };
    let level = file(&state, "level.dat");
    let notes = file(&state, "notes.dat");
    let invalid = file(&state, "broken.dat");
    let explicit = file(&state, "broken.nbt");
    action(&mut state, &repo, Action::OpenFile(level));
    let model = state.model();
    let is_nbt = |model: &crate::presentation::WorkbenchModel| {
        model
            .editor
            .nbt
            .as_ref()
            .is_some_and(|view| view.data.is_some())
            || model
                .editor
                .document
                .as_ref()
                .is_some_and(|doc| doc.nbt_edit.is_some())
    };
    assert!(is_nbt(&model));
    assert!(!model.editor.tabs.iter().any(|tab| tab.dirty));
    if cfg!(target_os = "linux") {
        assert!(model.editor.nbt.is_none());
        let document = model.editor.document.unwrap();
        assert!(document.editable);
        assert!(document.document.text.contains("42"));
    } else {
        assert!(model.status.nbt_view && model.status.caret.is_none());
        assert!(model.editor.document.is_none());
    }
    assert!(state.next_save(std::time::Instant::now(), true).0.is_none());
    action(&mut state, &repo, Action::OpenFile(notes));
    assert_eq!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "\nordinary text\n"
    );
    assert!(state.model().editor.nbt.is_none());
    action(&mut state, &repo, Action::OpenFile(invalid));
    assert!(state.model().editor.nbt.is_none());
    assert!(
        !state
            .model()
            .editor
            .tabs
            .iter()
            .any(|tab| tab.id == invalid)
    );
    action(&mut state, &repo, Action::OpenFile(explicit));
    let failed = state.model().editor.nbt.unwrap();
    assert!(failed.data.is_none());
    assert!(matches!(failed.notice, Key::NbtInvalid));
    action(&mut state, &repo, Action::OpenFile(level));
    let request = state.request_active_deferred();
    complete(&mut state, &repo, request);
    assert!(is_nbt(&state.model()));
    let mut restored = Presentation::new(Localization::russian());
    let effect = restored.load_session(state.session_snapshot(Default::default()));
    complete(&mut restored, &repo, effect);
    assert!(is_nbt(&restored.model()));
    assert_eq!(restored.model().editor.tabs.len(), 3);
    assert_eq!(fs::read(root.join("level.dat")).unwrap(), raw);
    assert_eq!(
        fs::read_to_string(root.join("notes.dat")).unwrap(),
        "\nordinary text\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn nbt_snbt_save_never_uses_text_autosave_and_retains_conflicts() {
    use crate::domain::nbt::TagKind;
    use crate::localization::Key;
    use std::time::{Duration, Instant};

    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let path = root.join("level.dat");
    let raw = [10, 0, 0, 3, 0, 1, b'x', 0, 0, 0, 42, 0];
    fs::write(&path, raw).unwrap();
    fs::write(root.join("other.txt"), "Other").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    let project = repo.add_root(&project_id, "root", &root).unwrap();
    let source = ProjectFileId::new(project.roots()[0].id(), "level.dat".into());
    let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
    // Недоступный журнал не мешает безопасному двоичному просмотру.
    assert!(matches!(
        classify_file(
            &project,
            Err(ProjectError::StorageUnavailable),
            &source,
            false
        ),
        Ok(RestoredFile::Nbt(crate::workspace::NbtState::Ready(
            _,
            Key::NbtRecoveryBlocked
        )))
    ));
    let exceptions = [
        (
            "special.nbt",
            vec![10, 0, 0, 5, 0, 1, b'f', 127, 128, 0, 1, 0],
            Key::NbtSnbtNonFinite,
        ),
        (
            "empty.nbt",
            vec![10, 0, 0, 9, 0, 1, b'l', 8, 0, 0, 0, 0, 0],
            Key::NbtSnbtTypedEmpty,
        ),
        (
            "key.nbt",
            vec![10, 0, 0, 1, 0, 0, 1, 0],
            Key::NbtSnbtEmptyKey,
        ),
    ];
    for (name, bytes, expected) in exceptions {
        let path = root.join(name);
        fs::write(&path, &bytes).unwrap();
        let id = ProjectFileId::new(project.roots()[0].id(), name.into());
        let Ok(RestoredFile::Nbt(crate::workspace::NbtState::Ready(_, reason))) =
            classify_file(&project, Ok(&recovery), &id, false)
        else {
            panic!("ограничение SNBT не должно скрывать NBT от просмотра");
        };
        assert!(reason == expected);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project_id));
    let model = state.model();
    let file = |name| {
        model
            .project
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) if row.label.as_ref() == name => Some(id),
                _ => None,
            })
            .unwrap()
    };
    let level = file("level.dat");
    let other = file("other.txt");
    let now = Instant::now();
    let settle = |state: &mut Presentation| {
        let job = state.next_nbt_job(now + Duration::from_secs(2)).0.unwrap();
        let id = job.id;
        assert!(state.finish_nbt_job(
            id,
            nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), job)
        ));
    };
    action(&mut state, &repo, Action::OpenFile(level));
    let malformed = "{ x: 43, new: [1b, 2s] }";
    assert!(state.update_text(level, malformed.into(), now));
    assert_eq!(fs::read(&path).unwrap(), raw);
    assert!(state.next_save(now, true).0.is_none());

    // Ctrl+S в той же ревизии до debounce запускает проверку текста,
    // но не меняет байты при несовместимых типах элементов.
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    let invalid = state.next_nbt_job(now).0.unwrap();
    assert!(invalid.id.is_save());
    assert!(state.finish_nbt_job(
        invalid.id,
        nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), invalid)
    ));
    assert_eq!(fs::read(&path).unwrap(), raw);
    let draft = state.model().editor.document.unwrap();
    assert_eq!(draft.document.text.as_ref(), malformed);
    assert!(draft.document.first_error().is_some());
    assert!(matches!(
        draft.nbt_edit.unwrap().notice,
        Some(Key::NbtSnbtMixedList)
    ));

    // Несохранённая вкладка остаётся при переключении и не уходит
    // в текстовое автосохранение. Точный суффикс — часть текста.
    assert!(state.update_text(level, "{ x: 43, new: 1b }".into(), now));
    action(&mut state, &repo, Action::OpenFile(other));
    assert!(state.nbt_pending_exit(&[level]));
    assert_eq!(state.dispatch(Action::CloseFile(level)), Effect::None);
    action(&mut state, &repo, Action::OpenFile(level));
    let generation = state.model().editor.document.unwrap().generation;
    let analysis = state.next_nbt_job(now + Duration::from_secs(2)).0.unwrap();
    assert!(!analysis.id.is_save());
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    // Старый ответ подсветки не должен снять блокировку записи.
    assert!(!state.finish_nbt_job(
        analysis.id,
        nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), analysis)
    ));
    let saving = state.next_nbt_job(now + Duration::from_secs(2)).0.unwrap();
    action(&mut state, &repo, Action::OpenFile(other));
    assert!(state.nbt_pending_exit(&[level]));
    // Удерживаем транспорт результата записи, а второй файловый
    // writer действительно отправляем через очередь ProjectIo.
    let mut io = ProjectIo::new(Ok(repo.clone()));
    io.recovery = Ok(recovery.clone());
    let context = IoHost::headless();
    let (release, recv) = mpsc::channel();
    io.nbt_pending = Some((saving.id, recv));
    assert!(io.saving()); // Блокирует также pump_autosave.
    let queued = ProjectOperation::Create("queued-after-nbt".into());
    io.submit(&context, queued);
    assert!(io.pending.is_none());
    assert!(io.queued.is_some());
    assert!(io.project_pending());
    assert!(io.take_nbt(&context).is_none());
    let saved_id = saving.id;
    assert!(
        release
            .send(nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), saving))
            .is_ok()
    );
    let (id, result) = io.take_nbt(&context).unwrap();
    assert!(!io.saving());
    assert!(io.queued.is_none());
    assert!(state.finish_nbt_job(id, result));
    assert!(matches!(
        io.pending
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
            .unwrap(),
        ProjectCompletion::Created(Ok(_))
    ));
    // Отключившийся writer тоже освобождает очередь, не выдавая успех.
    let (disconnected, recv) = mpsc::channel();
    io.nbt_pending = Some((saved_id, recv));
    io.submit(&context, ProjectOperation::List);
    drop(disconnected);
    assert!(matches!(
        io.take_nbt(&context),
        Some((_, NbtOutcome::Failed(_)))
    ));
    assert!(io.queued.is_none());
    assert!(matches!(
        io.pending
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
            .unwrap(),
        ProjectCompletion::Listed(Ok(_))
    ));
    assert!(!state.nbt_pending_exit(&[level]));
    let reopen = state.dispatch(Action::OpenFile(level));
    assert!(matches!(
        reopen,
        Effect::Project(ProjectOperation::ReadFile { .. })
    ));
    complete(&mut state, &repo, reopen);
    let reopened = state.model().editor.document.unwrap();
    assert_ne!(reopened.generation, generation);
    let saved = project.read_nbt(&source).unwrap().unwrap();
    let children: Vec<_> = saved.children(saved.root()).collect();
    assert_eq!(saved.node(children[0]).unwrap().kind, TagKind::Int);
    assert_eq!(saved.value(children[0]).as_deref(), Some("43"));
    assert_eq!(saved.node(children[1]).unwrap().kind, TagKind::Byte);

    let malformed = "{
  x: 43,
  new: }
}";
    assert!(state.update_text(level, malformed.into(), now));
    let waiting = state.model().editor.document.unwrap();
    assert!(waiting.document.analysis().is_none());
    let Some(crate::workspace::SyntaxAnalysis::Snbt(visual)) =
        waiting.document.highlight_analysis()
    else {
        panic!("цвет неизменного соседа остаётся на экране до проверки");
    };
    assert!(
        visual
            .highlights
            .iter()
            .any(|token| { waiting.document.text.get(token.range.clone()) == Some("43") })
    );
    settle(&mut state);
    let invalid = state.model().editor.document.unwrap();
    assert!(invalid.document.first_error().is_some());
    assert!(invalid.document.analysis().is_some());
    assert!(!invalid.nbt_edit.unwrap().can_save);
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    assert!(state.next_nbt_job(now + Duration::from_secs(2)).0.is_none());
    assert!(state.update_text(level, "{ x: 43, new: 1b }".into(), now));
    settle(&mut state);
    assert_eq!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .published_counts()
            .unwrap()
            .errors,
        0
    );
    // Набор с интервалами меньше 150 мс не должен бесконечно переносить
    // анализ; завершённый снимок виден ещё до отпускания клавиши.
    assert!(state.update_text(level, r#"{ x: 43 new: "test" }"#.into(), now));
    for n in 1..=10 {
        let when = now + Duration::from_millis(n * 90);
        let text = format!(r#"{{ x: 43 new: "{}" }}"#, "t".repeat(n as usize));
        assert!(state.update_text(level, text, when));
        let (job, wake) = state.next_nbt_job(when);
        assert!(job.is_none());
        assert_eq!(
            wake,
            Some((when + Duration::from_millis(150)).min(now + Duration::from_secs(1)))
        );
    }
    let outdated = state.next_nbt_job(now + Duration::from_secs(1)).0.unwrap();
    let outdated_id = outdated.id;
    let repeated = outdated.text.clone();
    assert!(state.update_text(
        level,
        r#"{ x: 43 new: "more typing" }"#.into(),
        now + Duration::from_millis(1_050),
    ));
    assert!(state.finish_nbt_job(
        outdated.id,
        nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), outdated)
    ));
    let during = state.model().editor.document.unwrap();
    assert!(during.document.published_counts().unwrap().errors > 0);
    assert!(!during.document.diagnostics_current());
    assert!(during.document.analysis().is_none());
    assert!(during.document.first_error().is_none());
    assert!(during.nbt_edit.as_ref().unwrap().notice.is_none());
    assert!(during.nbt_edit.as_ref().unwrap().can_save);
    // Визуальный ответ на старый текст не блокирует Ctrl+S и не запускает
    // запись. Только текущий текст проверяется заново в записи.
    let before_invalid_save = fs::read(&path).unwrap();
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    let rejected_save = state
        .next_nbt_job(now + Duration::from_millis(1_050))
        .0
        .unwrap();
    assert!(rejected_save.id.is_save());
    assert!(state.finish_nbt_job(
        rejected_save.id,
        nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), rejected_save)
    ));
    assert_eq!(fs::read(&path).unwrap(), before_invalid_save);
    assert!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .diagnostics_current()
    );
    // Повторный поздний ответ не отзывает подтверждённое состояние новой
    // ревизии и не отменяет проверку точного текста.
    let (preview, validation) = crate::workspace::PreviewText::for_snbt_snapshot(repeated, None);
    assert!(!state.finish_nbt_job(outdated_id, NbtOutcome::Analyzed(validation, preview)));
    assert!(
        !state
            .model()
            .editor
            .document
            .unwrap()
            .nbt_edit
            .unwrap()
            .can_save
    );
    assert!(state.update_text(
        level,
        "{ x: 44, new: 1b }".into(),
        now + Duration::from_millis(1_100)
    ));
    settle(&mut state);
    let repaired = state.model().editor.document.unwrap();
    assert!(repaired.document.first_error().is_none());
    assert!(repaired.nbt_edit.unwrap().can_save);
    fs::write(&path, raw).unwrap();
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    settle(&mut state);
    assert_eq!(fs::read(&path).unwrap(), raw);
    assert!(state.nbt_pending_exit(&[level]));
    assert!(state.next_save(now, true).0.is_none());
    let document = state.model().editor.document.unwrap();
    assert!(document.document.text.contains("44"));
    assert!(matches!(
        document.nbt_edit.unwrap().notice,
        Some(Key::NbtSaveConflict)
    ));
    // Журнал мог измениться между открытием NBT и нажатием Ctrl+S.
    recovery
        .record_draft(&project, &source, "old", "late text draft", None)
        .unwrap();
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    settle(&mut state);
    assert!(state.nbt_pending_exit(&[level]));
    assert!(matches!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .nbt_edit
            .unwrap()
            .notice,
        Some(Key::NbtRecoveryBlocked)
    ));
    assert_eq!(fs::read(&path).unwrap(), raw);
    assert_eq!(
        recovery
            .recover(&project, &source, None)
            .unwrap()
            .unwrap()
            .text,
        "late text draft"
    );
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    let unavailable = state.next_nbt_job(Instant::now()).0.unwrap();
    assert!(state.finish_nbt_job(
        unavailable.id,
        nbt::execute(
            Ok(repo.clone()),
            Err(ProjectError::StorageUnavailable),
            unavailable
        )
    ));
    assert!(matches!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .nbt_edit
            .unwrap()
            .notice,
        Some(Key::NbtRecoveryBlocked)
    ));
    state.discard_nbt_edits(&[level]);
    assert!(!state.nbt_pending_exit(&[level]));
    assert_eq!(state.dispatch(Action::CloseFile(level)), Effect::Changed);
}

#[cfg(target_os = "linux")]
#[test]
fn nbt_known_type_survives_whole_line_edit_save_and_undo_across_saves() {
    use crate::domain::nbt::{Compression, TagKind};
    use crate::presentation::EditorInput;
    use std::{io::Write, time::Instant};

    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let path = root.join("level.dat_old");
    let raw = [
        10, 0, 4, b'T', b'e', b's', b't', 3, 0, 1, b'x', 0, 0, 0, 42, 3, 0, 1, b'y', 0, 0, 0, 42, 0,
    ];
    let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    writer.write_all(&raw).unwrap();
    let initial = writer.finish().unwrap();
    fs::write(&path, &initial).unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    let project = repo.add_root(&project_id, "root", &root).unwrap();
    let source = ProjectFileId::new(project.roots()[0].id(), "level.dat_old".into());
    let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project_id));
    let level = state
        .model()
        .project
        .unwrap()
        .rows
        .iter()
        .find_map(|row| match row.id {
            TreeId::File(id) if row.label.as_ref() == "level.dat_old" => Some(id),
            _ => None,
        })
        .unwrap();
    action(&mut state, &repo, Action::OpenFile(level));
    action(&mut state, &repo, Action::FocusEditor);
    let settle = |state: &mut Presentation| {
        let job = state
            .next_nbt_job(Instant::now() + std::time::Duration::from_secs(2))
            .0
            .unwrap();
        let id = job.id;
        assert!(state.finish_nbt_job(
            id,
            nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), job)
        ));
    };
    let dispatch = |state: &mut Presentation, commands: Vec<EditorInput>| {
        let (mut batch, enabled) = state.editor_input_target().unwrap();
        assert!(enabled);
        batch.commands = commands;
        let response = state.apply_editor_batch(batch, Instant::now());
        assert!(response.changed && response.error.is_none());
    };
    let disk = || {
        let doc = project.read_nbt(&source).unwrap().unwrap();
        assert_eq!(doc.compression(), Compression::Gzip);
        assert_eq!(doc.name(doc.root()).as_deref(), Some("Test"));
        doc.children(doc.root())
            .map(|id| {
                (
                    doc.name(id).unwrap().into_owned(),
                    doc.node(id).unwrap().kind,
                    doc.value(id).unwrap().into_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let assert_disk = |kind, value: &str| {
        assert_eq!(
            disk(),
            vec![
                ("x".into(), kind, value.into()),
                ("y".into(), TagKind::Int, "42".into())
            ]
        );
    };
    let document = state.model().editor.document.unwrap();
    let text = document.document.text.as_ref().to_owned();
    let x = text.find("x: 42").unwrap();
    dispatch(
        &mut state,
        vec![EditorInput::ReplaceRange {
            range: x..x + "x: 42".len(),
            text: "x: 42L".into(),
        }],
    );
    settle(&mut state);
    assert!(state.nbt_pending_exit(&[level]));
    assert_eq!(fs::read(&path).unwrap(), initial);
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    settle(&mut state);
    assert_disk(TagKind::Long, "42");
    assert!(!state.nbt_pending_exit(&[level]));

    dispatch(
        &mut state,
        vec![EditorInput::ReplaceRange {
            range: x..x + "x: 42L".len(),
            text: "x: 43L".into(),
        }],
    );
    settle(&mut state);
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    settle(&mut state);
    assert_disk(TagKind::Long, "43");

    // Отмена двух изменений текста (включая литерал типа) после
    // двух сохранений не меняет соседний Int.
    dispatch(&mut state, vec![EditorInput::Undo, EditorInput::Undo]);
    settle(&mut state);
    assert_eq!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        text
    );
    assert!(state.nbt_pending_exit(&[level]));
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    settle(&mut state);
    assert_disk(TagKind::Int, "42");

    dispatch(&mut state, vec![EditorInput::Redo, EditorInput::Redo]);
    settle(&mut state);
    assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
    settle(&mut state);
    assert_disk(TagKind::Long, "43");
    assert!(!state.nbt_pending_exit(&[level]));
    assert_eq!(state.dispatch(Action::CloseFile(level)), Effect::Changed);
    action(&mut state, &repo, Action::OpenFile(level));
    let reopened = state.model().editor.document.unwrap();
    assert!(reopened.document.text.contains("x: 43L"));
    assert_eq!(
        reopened.document.syntax_format(),
        Some(crate::workspace::SyntaxFormat::Snbt)
    );
    assert!(!reopened.nbt_edit.unwrap().can_save);
}

#[cfg(target_os = "linux")]
#[test]
fn nbt_classification_preserves_durable_text_conflict() {
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    let project = repo.add_root(&project_id, "root", &root).unwrap();
    let source = ProjectFileId::new(project.roots()[0].id(), "notes.dat".into());
    fs::write(root.join("notes.dat"), "original").unwrap();
    let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
    recovery
        .record_draft(&project, &source, "original", "unsaved text", None)
        .unwrap();
    let raw = [10, 0, 0, 0];
    fs::write(root.join("notes.dat"), raw).unwrap();
    let binding = repo.open(&project_id).unwrap().roots()[0].binding();
    let result = load_file(Ok(repo), Ok(recovery), project_id, &source, &binding).unwrap();
    let LoadedFile::Text(document) = result else {
        panic!("lost the existing text draft")
    };
    assert_eq!(document.preview.text.as_ref(), "unsaved text");
    assert_eq!(fs::read(root.join("notes.dat")).unwrap(), raw);
}

#[cfg(target_os = "linux")]
#[test]
fn nbt_explicit_missing_source_keeps_durable_text_conflict() {
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    let project = repo.add_root(&project_id, "root", &root).unwrap();
    let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
    for name in ["missing.nbt", "missing.dat"] {
        let source = ProjectFileId::new(project.roots()[0].id(), name.into());
        fs::write(root.join(name), "original").unwrap();
        recovery
            .record_draft(&project, &source, "original", "unsaved text", None)
            .unwrap();
        fs::remove_file(root.join(name)).unwrap();
        let binding = repo.open(&project_id).unwrap().roots()[0].binding();
        let result = load_file(
            Ok(repo.clone()),
            Ok(RecoveryRepository::new(
                repo.storage_path().join("recovery-tests"),
            )),
            project_id,
            &source,
            &binding,
        )
        .unwrap();
        let LoadedFile::Text(document) = result else {
            panic!("lost the missing text draft")
        };
        assert_eq!(document.preview.text.as_ref(), "unsaved text");
        assert!(!root.join(name).exists());
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn image_classification_keeps_pending_text_recovery_conflict() {
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let png = include_bytes!("../../../../codecs/src/image_preview/fixtures/alpha.png");
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    let project = repo.add_root(&project_id, "root", &root).unwrap();
    let source = ProjectFileId::new(project.roots()[0].id(), "notes".into());
    fs::write(root.join("notes"), "original").unwrap();
    let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
    recovery
        .record_draft(&project, &source, "original", "unsaved text", None)
        .unwrap();
    fs::write(root.join("notes"), png).unwrap();
    let binding = repo.open(&project_id).unwrap().roots()[0].binding();
    let result = load_file(Ok(repo), Ok(recovery), project_id, &source, &binding).unwrap();
    let LoadedFile::Text(document) = result else {
        panic!("lost the existing text draft")
    };
    assert_eq!(document.preview.text.as_ref(), "unsaved text");
    assert_eq!(fs::read(root.join("notes")).unwrap(), png);
}

#[test]
fn preview_open_errors_are_reported_without_tabs() {
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("binary.yml"), b"binary\0\xff").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project = repo.create("test").unwrap();
    repo.add_root(&project.id(), "root", &root).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project.id()));
    let rows = state.model().project.unwrap().rows;
    let file = rows
        .iter()
        .find_map(|row| match row.id {
            TreeId::File(id) => Some(id),
            _ => None,
        })
        .unwrap();
    action(&mut state, &repo, Action::OpenFile(file));
    assert!(state.model().editor.tabs.is_empty());
    assert!(state.project_status().is_some());
}
