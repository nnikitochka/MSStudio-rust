use super::*;

#[cfg(any(target_os = "linux", windows))]
#[test]
fn editor_shared_command_and_undo_preserve_exact_bom_crlf_on_disk() {
    use crate::domain::editor_engine::Selection;
    use crate::presentation::{EditorInput as E, EditorOperation as Op};
    let original = "\u{feff}title: ё🚀\r\nsecond: x\r\nlast: 42\r\n";
    let target = "\u{feff}  title: ё🚀\r\n  second: x\r\nlast: 42\r\n";
    let mut f = EditingFixture::for_file("config.yml", original);
    let now = std::time::Instant::now();
    let initial = Selection {
        anchor: "title: ё🚀\nsecond: x\n".len(),
        head: 0,
    };
    let input = editor_batch(
        &f.state,
        vec![
            E::SetSelection {
                anchor: initial.anchor,
                head: initial.head,
            },
            E::Operation(Op::Indent),
            E::PublishSelection,
        ],
    );
    let feedback = f.state.apply_editor_batch(input, now);
    assert!(feedback.changed && feedback.error.is_none());
    assert_eq!(
        feedback.primary.as_deref(),
        Some("  title: ё🚀\n  second: x\n")
    );
    assert_eq!(
        fs::read_to_string(f.root.join("config.yml")).unwrap(),
        original
    );
    let selection = f
        .state
        .model()
        .editor
        .document
        .unwrap()
        .editor_buffer
        .unwrap()
        .primary;
    assert_eq!(
        selection,
        Selection {
            anchor: initial.anchor + 4,
            head: 0
        }
    );
    let record = f.state.next_save(now, true).0.unwrap();
    assert_eq!(record.phase, SavePhase::Record);
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    assert_eq!(commit.phase, SavePhase::Commit);
    f.save(commit).unwrap();
    assert_eq!(
        fs::read_to_string(f.root.join("config.yml")).unwrap(),
        target
    );

    let input = editor_batch(&f.state, vec![E::Undo]);
    assert!(f.state.apply_editor_batch(input, now).changed);
    let selection = f
        .state
        .model()
        .editor
        .document
        .unwrap()
        .editor_buffer
        .unwrap()
        .primary;
    assert_eq!(selection, initial);
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(
        fs::read_to_string(f.root.join("config.yml")).unwrap(),
        original
    );
    assert!(!f.state.edit_pending(&[f.file]));
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn editor_text_drop_and_single_undo_preserve_disk_bom_crlf() {
    use crate::domain::editor_engine::Selection;
    use crate::presentation::EditorInput as E;
    let original = "\u{feff}title: ё🚀\r\nsecond: x\r\nlast: 42\r\n";
    let moved = "\u{feff}second: x\r\nlast: 42\r\ntitle: ё🚀\r\n";
    let mut f = EditingFixture::for_file("config.yml", original);
    let now = std::time::Instant::now();
    let file = f.root.join("config.yml");
    let primary = Selection {
        anchor: 0,
        head: "title: ё🚀\n".len(),
    };
    let input = editor_batch(
        &f.state,
        vec![E::SetSelection {
            anchor: primary.anchor,
            head: primary.head,
        }],
    );
    assert!(f.state.apply_editor_batch(input, now).changed);
    let input = editor_batch(
        &f.state,
        vec![E::DropSelection {
            source: primary,
            target: "title: ё🚀\nsecond: x\nlast: 42\n".len(),
            copy: false,
        }],
    );
    let feedback = f.state.apply_editor_batch(input, now);
    assert!(feedback.text_changed && feedback.error.is_none());
    assert_eq!(fs::read(&file).unwrap(), original.as_bytes());
    for (command, bytes) in [(None, moved), (Some(E::Undo), original)] {
        if let Some(command) = command {
            let input = editor_batch(&f.state, vec![command]);
            assert!(f.state.apply_editor_batch(input, now).text_changed);
        }
        for phase in [SavePhase::Record, SavePhase::Commit] {
            let job = f.state.next_save(now, true).0.unwrap();
            assert_eq!(job.phase, phase);
            f.save(job).unwrap();
        }
        assert_eq!(fs::read(&file).unwrap(), bytes.as_bytes());
        assert!(!f.state.edit_pending(&[f.file]));
    }
    let doc = f.state.model().editor.document.unwrap();
    assert_eq!(doc.editor_buffer.unwrap().primary, primary);
    let input = editor_batch(&f.state, vec![E::Undo]);
    assert!(!f.state.apply_editor_batch(input, now).changed);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn editor_preserves_order_bom_crlf_and_late_record() {
    use crate::presentation::{EditorInput as E, EditorMove};
    let original = "\u{feff}value: old\r\nlater: 42\r\n";
    let mut f = EditingFixture::for_file("config.yml", original);
    assert!(
        f.state
            .model()
            .editor
            .document
            .unwrap()
            .editor_buffer
            .is_some()
    );
    let now = std::time::Instant::now();
    let stale = editor_batch(&f.state, vec![E::SelectAll, E::Insert("stale".into())]);
    let input = editor_batch(
        &f.state,
        vec![
            E::Move {
                direction: EditorMove::DocumentStart,
                extend: false,
            },
            E::MoveVertical {
                rows: 1,
                page_scroll: false,
                extend: true,
                exact: None,
            },
            E::Insert("значение: ё🚀\r\n".into()),
            E::Backspace,
            E::Insert("\n".into()),
        ],
    );
    assert!(f.state.apply_editor_batch(input, now).changed);
    assert!(!f.state.apply_editor_batch(stale, now).changed);
    let first = f.state.next_save(now, true).0.expect("запись черновика");
    assert_eq!(first.phase, SavePhase::Record);
    let target = f.root.join("config.yml");
    assert_eq!(fs::read_to_string(&target).unwrap(), original);
    let input = editor_batch(
        &f.state,
        vec![
            E::Move {
                direction: EditorMove::DocumentStart,
                extend: false,
            },
            E::MoveVertical {
                rows: 1,
                page_scroll: false,
                extend: true,
                exact: None,
            },
            E::Insert("значение: более новое\n".into()),
            E::Undo,
            E::Redo,
        ],
    );
    assert!(f.state.apply_editor_batch(input, now).changed);
    f.save(first).unwrap();
    {
        // Полностью заменённая строка не обязана иметь временные
        // цвета, но реальный числовой токен нетронутой строки должен
        // пережить обе правки и устаревший результат анализа.
        let document = f.state.model().editor.document.unwrap().document;
        assert!(document.analysis().is_none());
        let number = document.text.find("42").unwrap();
        assert_eq!(
            document
                .highlight_analysis()
                .and_then(|analysis| analysis.number_at(number)),
            Some(number..number + 2)
        );
    }
    assert_eq!(fs::read_to_string(&target).unwrap(), original);
    let record = f.state.next_save(now, true).0.expect("новый черновик");
    assert_eq!(record.phase, SavePhase::Record);
    assert_eq!(
        record.previous.as_deref(),
        Some("\u{feff}значение: ё🚀\r\nlater: 42\r\n")
    );
    f.save(record).unwrap();
    assert!(
        f.state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .analysis()
            .is_some()
    );
    let commit = f
        .state
        .next_save(now, true)
        .0
        .expect("подтверждённый новый черновик");
    assert_eq!(commit.phase, SavePhase::Commit);
    f.save(commit).unwrap();
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "\u{feff}значение: более новое\r\nlater: 42\r\n"
    );
    assert!(!f.state.edit_pending(&[f.file]));
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn editor_blocks_invalid_input_and_preserves_external_changes() {
    use crate::presentation::EditorInput as E;
    let mut f = EditingFixture::config();
    let now = std::time::Instant::now();
    let target = f.root.join("config.yml");
    let input = editor_batch(
        &f.state,
        vec![E::Insert(
            "x".repeat(crate::workspace::MAX_EDITOR_LINE_COLUMNS + 1),
        )],
    );
    let failure = f.state.apply_editor_batch(input, now);
    assert_eq!(
        failure.error,
        Some(crate::domain::editor_engine::EditError::BudgetRejected)
    );
    assert!(!failure.changed);
    let input = editor_batch(&f.state, vec![E::Undo]);
    assert!(!f.state.apply_editor_batch(input, now).changed);
    assert!(!f.state.edit_pending(&[f.file]));
    let input = editor_batch(
        &f.state,
        vec![
            E::Insert("x".into()),
            E::SetCaret {
                byte: 0,
                extend: false,
            },
            E::Insert("ignored".into()),
        ],
    );
    let mixed = f.state.apply_editor_batch(input, now);
    assert!(mixed.changed);
    assert_eq!(
        mixed.error,
        Some(crate::domain::editor_engine::EditError::StaleRevision)
    );
    assert_eq!(
        f.state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "xvalue: old\n"
    );
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    fs::write(&target, "внешняя правка\r\n").unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    assert_eq!(f.save(commit), Err(ProjectError::SaveConflict));
    assert_eq!(f.state.edit_blockers(&[f.file]), (true, true));
    assert_eq!(fs::read_to_string(&target).unwrap(), "внешняя правка\r\n");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn editor_large_raw_input_is_rejected_before_normalization_or_history() {
    use crate::domain::editor_engine::EditError;
    use crate::presentation::EditorInput as E;
    let mut f = EditingFixture::config();
    let now = std::time::Instant::now();
    let size = crate::domain::projects::MAX_FILE_BYTES as usize;
    let input = editor_batch(&f.state, vec![E::SelectAll]);
    assert!(f.state.apply_editor_batch(input, now).changed);
    let (revision, primary) = {
        let document = f
            .state
            .model()
            .editor
            .document
            .unwrap()
            .editor_buffer
            .unwrap();
        (document.revision, document.primary)
    };

    // Сырые байты больше двукратного предела, затем другой случай:
    // размер сырого ввода допустим, но одиночные CR не уменьшают объём.
    for value in ["\r\n".repeat(size + 1), "\r".repeat(size + 1)] {
        let input = editor_batch(&f.state, vec![E::Insert(value), E::Delete]);
        let result = f.state.apply_editor_batch(input, now);
        assert_eq!(result.error, Some(EditError::FileTooLarge));
        assert!(!result.changed);
        assert!(result.clipboard.is_none());
        let document = f.state.model().editor.document.unwrap();
        assert_eq!(document.document.text.as_ref(), "value: old\n");
        let view = document.editor_buffer.unwrap();
        assert_eq!(view.revision, revision);
        assert_eq!(view.primary, primary);
        assert!(f.state.next_save(now, true).0.is_none());
        assert!(!f.state.edit_pending(&[f.file]));
    }

    let undo = editor_batch(&f.state, vec![E::Undo]);
    assert!(!f.state.apply_editor_batch(undo, now).changed);
    let input = editor_batch(
        &f.state,
        vec![E::Insert("ключ: ё\r\n\rследующее: да\r\n".into())],
    );
    assert!(f.state.apply_editor_batch(input, now).changed);
    assert_eq!(
        f.state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "ключ: ё\n\nследующее: да\n"
    );
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(
        fs::read_to_string(f.root.join("config.yml")).unwrap(),
        "\u{feff}ключ: ё\r\n\r\nследующее: да\r\n"
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn editor_find_replace_autosaves_bom_crlf_and_undo_restores_exact_disk_bytes() {
    use crate::presentation::EditorInput as E;
    let mut f = EditingFixture::config();
    let now = std::time::Instant::now();
    let target = f.root.join("config.yml");
    let original = "\u{feff}value: old\r\n";
    assert_eq!(fs::read_to_string(&target).unwrap(), original);
    let range = "value: ".len().."value: old".len();
    let jump = editor_batch(
        &f.state,
        vec![E::FindJump {
            range: range.clone(),
            select: true,
        }],
    );
    let feedback = f.state.apply_editor_batch(jump, now);
    assert!(feedback.reveal_caret && !feedback.text_changed);
    assert!(f.state.next_save(now, true).0.is_none());

    let replace = editor_batch(
        &f.state,
        vec![E::ReplaceRange {
            range,
            text: "ёж🚀\nsecond: ok".into(),
        }],
    );
    let feedback = f.state.apply_editor_batch(replace, now);
    assert!(feedback.text_changed && feedback.error.is_none());
    let record = f.state.next_save(now, true).0.unwrap();
    assert_eq!(record.phase, SavePhase::Record);
    assert_eq!(fs::read_to_string(&target).unwrap(), original);
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    assert_eq!(commit.phase, SavePhase::Commit);
    f.save(commit).unwrap();
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "\u{feff}value: ёж🚀\r\nsecond: ok\r\n"
    );

    let undo = editor_batch(&f.state, vec![E::Undo]);
    assert!(f.state.apply_editor_batch(undo, now).text_changed);
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), original);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn indent_guides_survive_edit_and_exact_analysis_without_stale_semantics() {
    use crate::presentation::EditorInput as E;
    let source = "root:\n  child:\n    value: 1\n    other: 2\n  sibling:\n    last: 3";
    let mut f = EditingFixture::for_file("config.yml", source);
    let now = std::time::Instant::now();
    let geometry = |state: &Presentation| {
        let doc = state.model().editor.document.unwrap().document;
        let index = doc.indent_guides().unwrap();
        (0..doc.line_count())
            .map(|row| index.at(row).map(|g| g.column).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };
    let expected = geometry(&f.state);
    let at = source.find("value: 1").unwrap() + "value: 1".len();
    let input = editor_batch(
        &f.state,
        vec![
            E::SetCaret {
                byte: at,
                extend: false,
            },
            E::Insert("2".into()),
        ],
    );
    assert!(f.state.apply_editor_batch(input, now).text_changed);
    let doc = f.state.model().editor.document.unwrap().document;
    assert!(doc.analysis().is_none());
    assert_eq!(geometry(&f.state), expected);
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    assert!(
        f.state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .analysis()
            .is_some()
    );
    assert_eq!(geometry(&f.state), expected);
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();

    // Пока проверка не завершена, сохраняются прежние визуальные
    // отступы до возможной границы незакрытой строки. Точный частичный
    // результат заменяет эту проекцию: ошибочная группа не считается
    // доказанной, но независимая соседняя группа снова доступна.
    let current = f.state.model().editor.document.unwrap().document;
    let start = current.text.find("other: 2").unwrap() + "other: ".len();
    let input = editor_batch(
        &f.state,
        vec![E::ReplaceRange {
            range: start..start + 1,
            text: "\"".into(),
        }],
    );
    assert!(f.state.apply_editor_batch(input, now).text_changed);
    let partial = geometry(&f.state);
    assert_eq!(partial[2], vec![2]);
    assert_eq!(partial[3], vec![2]);
    assert!(partial[5].is_empty());
    f.save(f.state.next_save(now, true).0.unwrap()).unwrap();
    let exact = f.state.model().editor.document.unwrap().document;
    assert!(exact.first_error().is_some() && exact.analysis().is_some());
    let mut verified = vec![Vec::new(); 6];
    verified[5] = vec![2];
    assert_eq!(geometry(&f.state), verified);
    f.save(f.state.next_save(now, true).0.unwrap()).unwrap();

    let input = editor_batch(
        &f.state,
        vec![E::ReplaceRange {
            range: start..start + 1,
            text: "2".into(),
        }],
    );
    assert!(f.state.apply_editor_batch(input, now).text_changed);
    f.save(f.state.next_save(now, true).0.unwrap()).unwrap();
    assert_eq!(geometry(&f.state), expected);
    f.save(f.state.next_save(now, true).0.unwrap()).unwrap();

    // Авторитетно пустая структура удаляет прежние линии.
    let input = editor_batch(
        &f.state,
        vec![E::ReplaceRange {
            range: 0..source.len() + 1,
            text: "flat: true".into(),
        }],
    );
    assert!(f.state.apply_editor_batch(input, now).text_changed);
    f.save(f.state.next_save(now, true).0.unwrap()).unwrap();
    assert!(
        f.state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .indent_guides()
            .is_none()
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn editor_reopen_rejects_late_save_result_from_old_generation() {
    use crate::presentation::EditorInput as E;
    let mut f = EditingFixture::config();
    let now = std::time::Instant::now();
    let input = editor_batch(&f.state, vec![E::Insert("one".into())]);
    assert!(f.state.apply_editor_batch(input, now).changed);
    let record = f.state.next_save(now, true).0.unwrap();
    let delayed = SaveResult {
        encoded: record.encoded(),
        analysis: Some(record.analyze()),
        job: record.clone(),
        result: Ok(()),
    };
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    action(&mut f.state, &f.repo, Action::CloseFile(f.file));
    action(&mut f.state, &f.repo, Action::OpenFile(f.file));
    let input = editor_batch(&f.state, vec![E::Insert("two".into())]);
    assert!(f.state.apply_editor_batch(input, now).changed);
    assert!(!f.state.finish_save(delayed));
    let record = f.state.next_save(now, true).0.unwrap();
    assert_eq!(record.phase, SavePhase::Record);
    assert!(record.previous.is_none());
    assert_eq!(
        record.encoded().as_deref(),
        Some("\u{feff}twoonevalue: old\r\n")
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn autosave_draft_precedes_overwrite_and_stale_ack_does_not_clear_newer_edit() {
    let mut f = EditingFixture::config();
    let now = std::time::Instant::now();
    let target = f.root.join("config.yml");
    assert!(
        f.state
            .update_text(f.file, "значение: первый\n".into(), now)
    );
    let record = f.state.next_save(now, false).0.unwrap();
    assert_eq!(record.phase, SavePhase::Record);
    // API never autosaves until the worker has persisted the draft.
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "\u{feff}value: old\r\n"
    );
    assert!(
        f.state
            .update_text(f.file, "значение: второй 🚀\n".into(), now)
    );
    f.save(record).unwrap();
    let record = f.state.next_save(now, false).0.unwrap();
    assert_eq!(record.phase, SavePhase::Record);
    assert!(record.previous.is_some());
    f.save(record).unwrap();
    assert!(f.state.next_save(now, false).0.is_none());
    let commit = f.state.next_save(now, true).0.unwrap();
    assert_eq!(commit.phase, SavePhase::Commit);
    assert!(
        f.state
            .update_text(f.file, "значение: третий\n".into(), now)
    );
    f.save(commit).unwrap();
    assert!(f.state.edit_pending(&[f.file]));
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "\u{feff}значение: второй 🚀\r\n"
    );
    let record = f.state.next_save(now, true).0.unwrap();
    assert_eq!(&*record.baseline, "\u{feff}значение: второй 🚀\r\n");
    assert!(record.previous.is_none());
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert!(!f.state.edit_pending(&[f.file]));
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "\u{feff}значение: третий\r\n"
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn autosave_worker_failure_wakes_and_releases_waiting_project_operation() {
    let mut f = EditingFixture::config();
    let now = std::time::Instant::now();
    assert!(f.state.update_text(f.file, "value: edited\n".into(), now));
    let job = f.state.next_save(now, false).0.unwrap();
    let mut io = ProjectIo::new(Ok(f.repo.clone()));
    let (tx, rx) = mpsc::channel();
    io.saving = Some((job, rx));
    let (project_wake, project_ready) = mpsc::channel();
    let host = IoHost {
        wake: Arc::new(move || project_wake.send(()).unwrap()),
        ..IoHost::headless()
    };
    io.submit(&host, ProjectOperation::List);
    assert!(io.queued.is_some());

    // Обработчик пробуждения на настоящем потоке: он не должен обгонять
    // закрытие результата. Обработчик кадра здесь выполняется без таймера.
    let (wake_tx, wake_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        publish_save(tx, Arc::new(move || wake_tx.send(()).unwrap()), || {
            panic!("test save")
        });
    });
    wake_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    let failed = io.take_saved(&host).expect("одного пробуждения достаточно");
    assert_eq!(
        failed.result,
        Err(ProjectError::Io(std::io::ErrorKind::Other))
    );
    assert!(f.state.finish_save(failed));
    assert!(!io.saving());
    assert!(io.queued.is_none());
    project_ready
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    assert!(matches!(
        io.take_completed(),
        Some(ProjectCompletion::Listed(Ok(_)))
    ));
    assert!(!io.project_pending());
    assert_eq!(
        fs::read_to_string(f.root.join("config.yml")).unwrap(),
        "\u{feff}value: old\r\n"
    );
    worker.join().unwrap();
}
