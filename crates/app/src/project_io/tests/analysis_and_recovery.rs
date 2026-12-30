use super::*;

#[cfg(any(target_os = "linux", windows))]
#[test]
fn autosave_recovers_unlisted_drafts_and_conflict_is_copyable_not_written() {
    use crate::workspace::EditStatus;
    let target_name = "notes.custom";
    let mut f = EditingFixture::for_file(target_name, "\u{feff}value: old\r\n");
    let now = std::time::Instant::now();
    let target = f.root.join(target_name);
    assert!(f.state.update_text(f.file, "value: draft\n".into(), now));
    let draft_job = f.state.next_save(now, false).0.unwrap();
    f.save(draft_job).unwrap();
    let restored = f.fresh();
    let tab = restored.active_file().unwrap();
    assert_eq!(&*restored.document(tab).unwrap().text, "value: draft\n");
    assert_eq!(restored.edit_status(tab), EditStatus::Recovered);
    fs::write(&target, "value: external\n").unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    assert_eq!(f.save(commit), Err(ProjectError::SaveConflict));
    assert_eq!(f.state.edit_blockers(&[f.file]), (true, true));
    let recovered = f.fresh();
    let tab = recovered.active_file().unwrap();
    assert!(!recovered.can_edit(tab));
    assert_eq!(&*recovered.document(tab).unwrap().text, "value: draft\n");
    assert_eq!(fs::read_to_string(&target).unwrap(), "value: external\n");
    fs::remove_file(&target).unwrap();
    let deleted = f.fresh();
    let tab = deleted.active_file().unwrap();
    assert_eq!(&*deleted.document(tab).unwrap().text, "value: draft\n");
    assert!(!deleted.can_edit(tab));
    assert!(!deleted.file_ids().contains(&tab));
    assert!(deleted.document(tab).unwrap().analysis().is_none());
    assert!(!target.exists());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn bounded_mixed_recovery_uses_raw_journal_not_an_editable_encoding() {
    let name = "mixed.custom";
    let baseline = "\u{feff}old\r\nnext\nbare\rline";
    let draft = "\u{feff}новый\r\nnext 🚀\nbare\rline";
    let f = EditingFixture::for_file(name, baseline);
    f.repo
        .with_project(&f.project_id, |project| {
            let source = ProjectFileId::new(project.roots()[0].id(), name.into());
            f.recovery
                .record_draft(project, &source, baseline, draft, None)
        })
        .unwrap();
    let mut restored = f.fresh();
    let tab = restored.active_file().unwrap();
    assert_eq!(&*restored.document(tab).unwrap().text, draft);
    assert!(restored.editor_buffer_view(tab).is_some());
    assert!(!restored.can_edit(tab));
    assert!(restored.edit_dirty(tab));
    let target = f.root.join(name);
    assert_eq!(fs::read(&target).unwrap(), baseline.as_bytes());
    let job = restored
        .next_save(std::time::Instant::now(), true)
        .0
        .expect("raw recovery still pending");
    assert_eq!(job.phase, SavePhase::Commit);
    let result = execute_save(Ok(f.repo.clone()), Ok(f.recovery.clone()), job);
    assert_eq!(result.result, Ok(()));
    assert!(restored.finish_save(result));
    assert_eq!(fs::read(&target).unwrap(), draft.as_bytes());
    assert!(!restored.edit_dirty(tab));
    assert!(!restored.can_edit(tab));
    assert!(
        restored
            .next_save(std::time::Instant::now(), true)
            .0
            .is_none()
    );
    f.repo
        .with_project(&f.project_id, |project| {
            assert!(f.recovery.list(project)?.is_empty());
            Ok(())
        })
        .unwrap();
}

#[test]
fn yaml_preview_cache_is_bound_to_the_loaded_text_and_restores_fresh_analysis() {
    let sandbox = Sandbox::new();
    let root = sandbox.0.join("root");
    fs::create_dir(&root).unwrap();
    let good = "ключ: \"Привет 🚀\"\r\ncount: 2 # текст\r\n";
    let broken = "list: [1,\n";
    fs::write(root.join("good.YML"), good).unwrap();
    fs::write(root.join("broken.yaml"), broken).unwrap();
    fs::write(root.join("server.properties"), "port=25565\n").unwrap();
    fs::write(root.join("server.json5"), "{example: true,}\n").unwrap();
    let repo = ProjectRepository::new(sandbox.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    repo.add_root(&project_id, "root", &root).unwrap();

    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(project_id));
    let file = |name| {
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
    let (good_id, broken_id, properties_id, json_id) = (
        file("good.YML"),
        file("broken.yaml"),
        file("server.properties"),
        file("server.json5"),
    );

    action(&mut state, &repo, Action::OpenFile(good_id));
    let doc = state.model().editor.document.unwrap().document;
    assert_eq!(&*doc.text, good.replace("\r\n", "\n"));
    let analysis = doc.analysis().unwrap();
    let SyntaxAnalysis::Yaml(yaml) = analysis else {
        panic!("YAML expected")
    };
    assert!(!yaml.highlights.is_empty());
    assert!(yaml.diagnostics.is_empty());
    assert!(doc.bytes() > PreviewText::new(good.into()).bytes());
    assert_eq!(doc.line(0), "ключ: \"Привет 🚀\"");
    assert_eq!(doc.line_column(good.find('🚀').unwrap()), (1, 15));
    assert_eq!(doc.line_column(doc.text.find("count").unwrap()), (2, 1));
    assert_eq!(state.model().editor.syntax().unwrap().errors, 0);

    action(&mut state, &repo, Action::OpenFile(broken_id));
    let invalid = state.model().editor.document.unwrap().document;
    assert!(
        invalid
            .analysis()
            .unwrap()
            .diagnostics()
            .any(|d| d.kind == SyntaxDiagnosticKind::Syntax)
    );
    assert_eq!(state.model().editor.syntax().unwrap().errors, 1);
    action(&mut state, &repo, Action::OpenFile(properties_id));
    let status = state.model().editor.syntax().unwrap();
    assert_eq!(status.format, SyntaxFormat::Properties);
    assert_eq!(status.errors, 0);
    action(&mut state, &repo, Action::OpenFile(json_id));
    assert!(state.model().editor.syntax().is_none());
    assert!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .analysis()
            .is_none()
    );

    // Выбор существующей вкладки не запускает парсер и сохраняет тот же Arc.
    action(&mut state, &repo, Action::OpenFile(good_id));
    let selected = state.model().editor.document.unwrap().document;
    assert!(std::ptr::eq(analysis, selected.analysis().unwrap()));

    let snapshot = state.session_snapshot(Default::default());
    fs::write(root.join("good.YML"), broken).unwrap();
    let mut restored = Presentation::new(Localization::russian());
    let effect = restored.load_session(snapshot);
    complete(&mut restored, &repo, effect);
    let active = restored.model().editor.document.unwrap().document;
    assert_eq!(&*active.text, broken);
    assert!(
        active
            .analysis()
            .unwrap()
            .diagnostics()
            .any(|d| d.kind == SyntaxDiagnosticKind::Syntax)
    );
    assert!(!std::ptr::eq(analysis, active.analysis().unwrap()));
    assert_eq!(restored.model().editor.syntax().unwrap().errors, 1);
    assert_eq!(fs::read_to_string(root.join("good.YML")).unwrap(), broken);
    assert_eq!(
        fs::read_to_string(root.join("broken.yaml")).unwrap(),
        broken
    );
    assert_build_files(
        &root,
        &[
            "good.YML",
            "broken.yaml",
            "server.properties",
            "server.json5",
        ],
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn toml_analysis_follows_the_latest_edit_and_keeps_autosave_independent() {
    let initial = "name = \"Игрок🚀\"\ncount = 1\n";
    let target_name = "server.TOML";
    let mut f = EditingFixture::for_file(target_name, initial);
    let target = f.root.join(target_name);
    let now = std::time::Instant::now();
    let document = f.state.model().editor.document.unwrap().document;
    let Some(SyntaxAnalysis::Toml(toml)) = document.analysis() else {
        panic!("TOML expected");
    };
    assert!(!toml.highlights.is_empty());
    assert!(toml.diagnostics.is_empty());
    assert!(document.bytes() > PreviewText::new(initial.into()).bytes());
    let status = f.state.model().editor.syntax().unwrap();
    assert_eq!(status.format, SyntaxFormat::Toml);
    assert_eq!(status.errors, 0);

    let invalid = "name = \"Игрок🚀\"\ncount = [1,\n";
    assert!(f.state.update_text(f.file, invalid.into(), now));
    let stale = f.state.next_save(now, false).0.unwrap();
    assert_eq!(stale.phase, SavePhase::Record);
    // Незакрытый массив из старого снимка больше не существует. Общий LF
    // не позволяет запоздавшему проходу впервые рисовать ошибку у EOF.
    let valid = "name = \"Игрок🚀\"\ncount = 2\n";
    assert!(f.state.update_text(f.file, valid.into(), now));
    f.save(stale).unwrap();
    let current = f.state.model();
    let preview = &current.editor.document.as_ref().unwrap().document;
    assert_eq!(&*preview.text, valid);
    assert!(preview.analysis().is_none());
    assert!(current.editor.syntax().is_some_and(|syntax| syntax.pending
        && syntax.errors == 0
        && syntax.first_error.is_none()));

    assert!(
        preview
            .highlight_analysis()
            .unwrap()
            .display_diagnostics()
            .all(|d| !d.kind.is_error())
    );

    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), valid);

    // Даже синтаксически неверный текст остаётся пользовательским файлом:
    // проверка информирует, но не запрещает запись.
    let duplicate = "name = \"Игрок🚀\"\nname = \"Повтор\"\n";
    assert!(f.state.update_text(f.file, duplicate.into(), now));
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let status = f.state.model().editor.syntax().unwrap();
    assert_eq!(status.errors, 1);
    let error = status.first_error.unwrap();
    assert_eq!(error.kind, SyntaxDiagnosticKind::DuplicateKey);
    assert_eq!(error.line, 2);
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), duplicate);

    let mut restored = Presentation::new(Localization::russian());
    let effect = restored.load_session(f.state.session_snapshot(Default::default()));
    complete(&mut restored, &f.repo, effect);
    let doc = restored.model().editor.document.unwrap().document;
    assert_eq!(&*doc.text, duplicate);
    assert_eq!(doc.analysis().unwrap().format(), SyntaxFormat::Toml);
    assert_eq!(
        doc.first_error().unwrap().kind,
        SyntaxDiagnosticKind::DuplicateKey
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn properties_analysis_is_revision_bound_and_never_rewrites_java_values() {
    let initial = "name=Привет🚀\nname=\\q\n";
    let target_name = "server.PROPERTIES";
    let mut f = EditingFixture::for_file(target_name, initial);
    let target = f.root.join(target_name);
    let now = std::time::Instant::now();
    let document = f.state.model().editor.document.unwrap().document;
    let Some(SyntaxAnalysis::Properties(properties)) = document.analysis() else {
        panic!("Properties expected");
    };
    assert!(!properties.highlights.is_empty());
    assert!(properties.diagnostics.is_empty());
    assert!(document.bytes() > PreviewText::new(initial.into()).bytes());
    let status = f.state.model().editor.syntax().unwrap();
    assert_eq!(status.format, SyntaxFormat::Properties);
    assert_eq!(status.errors, 0);

    let invalid = "motd=Привет🚀\\uG123\n";
    assert!(f.state.update_text(f.file, invalid.into(), now));
    let stale = f.state.next_save(now, false).0.unwrap();
    let valid = "motd=Привет🚀\\u0041\n";
    assert!(f.state.update_text(f.file, valid.into(), now));
    f.save(stale).unwrap();
    let current = f.state.model();
    let preview = &current.editor.document.as_ref().unwrap().document;
    assert_eq!(&*preview.text, valid);
    assert!(preview.analysis().is_none());
    assert!(
        current
            .editor
            .syntax()
            .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
    );
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), valid);

    // Даже ошибочный Unicode сохраняется байт-в-байт, без исправления.
    assert!(f.state.update_text(f.file, invalid.into(), now));
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let status = f.state.model().editor.syntax().unwrap();
    assert_eq!(status.errors, 1);
    let error = status.first_error.unwrap();
    assert_eq!(error.kind, SyntaxDiagnosticKind::InvalidUnicodeEscape);
    assert_eq!((error.line, error.column), (1, 13));
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), invalid);

    let mut restored = Presentation::new(Localization::russian());
    let effect = restored.load_session(f.state.session_snapshot(Default::default()));
    complete(&mut restored, &f.repo, effect);
    let doc = restored.model().editor.document.unwrap().document;
    assert_eq!(&*doc.text, invalid);
    assert_eq!(doc.analysis().unwrap().format(), SyntaxFormat::Properties);
    assert_eq!(
        doc.first_error().unwrap().kind,
        SyntaxDiagnosticKind::InvalidUnicodeEscape
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn color_preview_waits_only_for_a_current_record() {
    let now = std::time::Instant::now();
    let mut fixture = EditingFixture::for_file("preview.yml", "motd: '&aBefore'\n");
    let file = fixture.file;
    assert!(!fixture.state.color_preview_waits_for_analysis(file));
    assert!(
        fixture
            .state
            .update_text(file, "motd: '&aAfter'\n".into(), now)
    );
    assert!(fixture.state.color_preview_waits_for_analysis(file));
    let record = fixture.state.next_save(now, true).0.unwrap();
    assert_eq!(record.phase, SavePhase::Record);
    fixture.save(record).unwrap();
    assert!(!fixture.state.color_preview_waits_for_analysis(file));
    assert!(
        fixture
            .state
            .update_text(file, "motd: '&aFailure'\n".into(), now)
    );
    let record = fixture.state.next_save(now, true).0.unwrap();
    assert!(fixture.state.finish_save(SaveResult {
        job: record,
        result: Err(ProjectError::Io(std::io::ErrorKind::Other)),
        analysis: None,
        encoded: None,
    }));
    assert!(!fixture.state.color_preview_waits_for_analysis(file));
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn sticky_headers_survive_incomplete_worker_roundtrip_without_reinstating_folds() {
    for (name, initial, invalid, flat) in [
        (
            "sticky.json",
            "{\n  \"root\": {\n    \"a\": 1,\n    \"b\": 2,\n    \"c\": 3,\n    \"d\": 4\n  }\n}\n",
            "{\n  \"root\": {\n    \"a\": 1,\n    \"b\": ,\n    \"c\": 3,\n    \"d\": 4\n  }\n}\n",
            "{\"root\": false}\n",
        ),
        (
            "sticky.conf",
            "root {\n  a = 1\n  b = 2\n  c = 3\n  d = 4\n}\n",
            "root {\n  a = 1\n  b = \n  c = 3\n  d = 4\n}\n",
            "root = false\n",
        ),
    ] {
        let mut fixture = EditingFixture::for_file(name, initial);
        let now = std::time::Instant::now();
        let headers = |state: &Presentation| {
            let doc = state.model().editor.document.unwrap().document;
            doc.highlight_analysis()
                .unwrap()
                .sticky_scopes()
                .scopes()
                .iter()
                .map(|scope| {
                    let range = scope.range();
                    assert!(doc.text.get(range.clone()).is_some());
                    doc.line(doc.line_index(range.start)).trim().to_owned()
                })
                .collect::<Vec<_>>()
        };
        let original = headers(&fixture.state);
        assert_eq!(original.len(), 1, "{name}");
        assert!(fixture.state.update_text(fixture.file, invalid.into(), now));
        assert_eq!(headers(&fixture.state), original, "{name}: pending");
        let record = fixture.state.next_save(now, true).0.unwrap();
        fixture.save(record).unwrap();
        let model = fixture.state.model();
        assert!(model.editor.syntax().unwrap().errors > 0, "{name}");
        let doc = model.editor.document.unwrap();
        assert!(
            doc.document.analysis().is_some(),
            "{name}: worker result must be authoritative for diagnostics"
        );
        assert!(
            doc.folding.is_none(),
            "{name}: no semantic folding from projected header"
        );
        assert_eq!(
            headers(&fixture.state),
            original,
            "{name}: worker returned an incomplete structure"
        );

        // Вторая ошибка в той же строке не сбрасывает сохранённый
        // визуальный индекс: предыдущий результат уже authoritative
        // по диагностике, но ещё не содержит доказанной структуры.
        let edited = invalid.replace("b", "bb");
        assert!(fixture.state.update_text(fixture.file, edited, now));
        assert_eq!(headers(&fixture.state), original, "{name}: next revision");
        let record = fixture.state.next_save(now, true).0.unwrap();
        fixture.save(record).unwrap();
        assert_eq!(
            headers(&fixture.state),
            original,
            "{name}: repeated incomplete result"
        );

        assert!(fixture.state.update_text(fixture.file, flat.into(), now));
        let record = fixture.state.next_save(now, true).0.unwrap();
        fixture.save(record).unwrap();
        assert!(
            headers(&fixture.state).is_empty(),
            "{name}: exact empty index replaces old markers"
        );
        if name == "sticky.conf" {
            // До завершения обратного поиска декларации панель сохраняет
            // последнюю опубликованную диагностику, а не промежуточный parse.
            assert_eq!(fixture.state.model().editor.syntax().unwrap().errors, 1);
            fixture.finish_hocon_analysis();
        }
        assert_eq!(
            fixture.state.model().editor.syntax().unwrap().errors,
            0,
            "{name}"
        );
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn json_analysis_is_revision_bound_and_autosave_preserves_raw_text() {
    let initial = "\u{feff}{\r\n  \"motd\": \"Привет🚀\", \"enabled\": true\r\n}\r\n";
    let target_name = "server.JSON";
    let mut f = EditingFixture::for_file(target_name, initial);
    let target = f.root.join(target_name);
    let now = std::time::Instant::now();
    let document = f.state.model().editor.document.unwrap().document;
    let Some(SyntaxAnalysis::Json(json)) = document.analysis() else {
        panic!("JSON expected");
    };
    assert!(!json.highlights.is_empty());
    assert!(json.diagnostics.is_empty());
    assert!(document.bytes() > PreviewText::new(document.text.to_string()).bytes());
    let status = f.state.model().editor.syntax().unwrap();
    assert_eq!(status.format, SyntaxFormat::Json);
    assert_eq!(status.errors, 0);

    let invalid = "{\n  \"motd\": \"Игрок🚀\\q\"\n}\n";
    let valid = "{\n  \"motd\": \"Игрок🚀\\u0041\", \"enabled\": false\n}\n";
    assert!(f.state.update_text(f.file, invalid.into(), now));
    let stale = f.state.next_save(now, false).0.unwrap();
    assert!(f.state.update_text(f.file, valid.into(), now));
    f.save(stale).unwrap();
    let model = f.state.model();
    let preview = &model.editor.document.as_ref().unwrap().document;
    assert_eq!(&*preview.text, valid);
    assert!(preview.analysis().is_none());
    assert!(
        model
            .editor
            .syntax()
            .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
    );
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    let raw = |text: &str| format!("\u{feff}{}", text.replace('\n', "\r\n"));
    assert_eq!(fs::read_to_string(&target).unwrap(), raw(valid));

    // Ошибочный текст сохраняется без вмешательства валидатора.
    assert!(f.state.update_text(f.file, invalid.into(), now));
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let status = f.state.model().editor.syntax().unwrap();
    assert_eq!(status.errors, 1);
    let error = status.first_error.unwrap();
    assert_eq!(error.kind, SyntaxDiagnosticKind::InvalidEscape);
    let position = invalid.find("\\q").unwrap();
    let expected = invalid[invalid.find('\n').unwrap() + 1..position]
        .chars()
        .count()
        + 1;
    assert_eq!((error.line, error.column), (2, expected));
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), raw(invalid));

    let mut restored = Presentation::new(Localization::russian());
    let effect = restored.load_session(f.state.session_snapshot(Default::default()));
    complete(&mut restored, &f.repo, effect);
    let doc = restored.model().editor.document.unwrap().document;
    assert_eq!(&*doc.text, invalid);
    assert_eq!(doc.analysis().unwrap().format(), SyntaxFormat::Json);
    assert_eq!(
        doc.first_error().unwrap().kind,
        SyntaxDiagnosticKind::InvalidEscape
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn colors_survive_rapid_unicode_edits_while_save_worker_is_withheld() {
    use crate::domain::yaml::YamlHighlightKind;
    let initial = "name: \"Игрок🚀\"\nkeep: \"unchanged\"\nnumber: 42\n";
    let mut f = EditingFixture::for_file("config.yml", initial);
    let now = std::time::Instant::now();
    let target = f.root.join("config.yml");
    let body = "name: \"Игрок😀a\"\nkeep: \"unchanged\"\nnumber: 42\n";
    assert!(f.state.update_text(f.file, body.into(), now));
    let stale = f.state.next_save(now, false).0.unwrap();

    // Рабочий поток ещё не закончил первую версию; редактируем другую
    // строку, затем удаляем Unicode-символ и вставляем целую строку.
    let second = "name: \"Игрок😀a\"\nkeep: \"unchanged\"\nnumber: 43\n";
    let third = "name: \"Игрокa\"\nkeep: \"unchanged\"\nnumber: 43\n";
    let latest = "name: \"Игрокa\"\nnew: \"🚀\"\nkeep: \"unchanged\"\nnumber: 43\n";
    for text in [second, third, latest] {
        assert!(f.state.update_text(f.file, text.into(), now));
        let current = f.state.model();
        let document = &current.editor.document.as_ref().unwrap().document;
        assert_eq!(&*document.text, text);
        assert!(document.analysis().is_none());
        assert!(document.first_error().is_none());
        assert!(
            current
                .editor
                .syntax()
                .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
        );
        let Some(SyntaxAnalysis::Yaml(analysis)) = document.highlight_analysis() else {
            panic!("projected YAML expected");
        };
        let start = text.find("keep:").unwrap();
        assert!(analysis.highlights.iter().any(|token| {
            token.kind == YamlHighlightKind::Key && token.range == (start..start + 4)
        }));
        assert!(analysis.highlights.iter().any(|token| {
            token.kind == YamlHighlightKind::Quoted && &text[token.range.clone()] == "\"unchanged\""
        }));
        assert!(document.bytes() > PreviewText::new(text.into()).bytes());
    }
    let pending = f.state.model().editor.document.unwrap().document;
    assert_eq!(fs::read_to_string(&target).unwrap(), initial);
    f.save(stale).unwrap();
    let after_stale = f.state.model().editor.document.unwrap().document;
    assert_eq!(&*pending.text, &*after_stale.text);
    let Some(SyntaxAnalysis::Yaml(visual)) = after_stale.highlight_analysis() else {
        panic!("no visual");
    };
    let key = latest.find("keep:").unwrap();
    assert!(
        visual
            .highlights
            .iter()
            .any(|token| token.kind == YamlHighlightKind::Key && token.range == (key..key + 4))
    );
    assert!(visual.diagnostics.is_empty());
    assert!(after_stale.analysis().is_none());

    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let exact = f.state.model();
    let document = &exact.editor.document.as_ref().unwrap().document;
    assert!(document.analysis().is_some());
    assert_eq!(exact.editor.syntax().unwrap().errors, 0);
    let Some(SyntaxAnalysis::Yaml(analysis)) = document.analysis() else {
        panic!("YAML expected")
    };
    assert!(analysis.highlights.iter().any(|token| {
        token.kind == YamlHighlightKind::Key && &latest[token.range.clone()] == "new"
    }));
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), latest);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn hocon_analysis_is_local_revision_bound_and_preserves_autosave() {
    let initial = "\u{feff}motd = \"Привет🚀\"\r\nvalue = ${?UNDEFINED}\r\ninclude file(\"missing-fixture.conf\")\r\n";
    let target_name = "server.HOCON";
    let mut f = EditingFixture::for_file(target_name, initial);
    let target = f.root.join(target_name);
    let now = std::time::Instant::now();
    let doc = f.state.model().editor.document.unwrap().document;
    let Some(SyntaxAnalysis::Hocon(hocon)) = doc.analysis() else {
        panic!("HOCON expected");
    };
    // Подстановки и include проверены по синтаксису без обращения к среде.
    assert!(!hocon.highlights.is_empty());
    assert!(hocon.diagnostics.is_empty());
    assert!(doc.bytes() > PreviewText::new(doc.text.to_string()).bytes());
    let status = f.state.model().editor.syntax().unwrap();
    assert_eq!(status.format, SyntaxFormat::Hocon);
    assert_eq!(status.errors, 0);
    assert!(!status.limited && !status.unavailable);

    let invalid = "motd = \"Привет🚀\\q\"\nvalue = ${?UNDEFINED}\n";
    let valid = "motd = \"Привет🚀\\u0041\"\nvalue = ${?UNDEFINED}\n";
    assert!(f.state.update_text(f.file, invalid.into(), now));
    let stale = f.state.next_save(now, false).0.unwrap();
    assert!(f.state.update_text(f.file, valid.into(), now));
    f.save(stale).unwrap();
    let model = f.state.model();
    let preview = &model.editor.document.as_ref().unwrap().document;
    assert_eq!(&*preview.text, valid);
    assert!(preview.analysis().is_none());
    assert!(
        model
            .editor
            .syntax()
            .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
    );
    let Some(SyntaxAnalysis::Hocon(projected)) = preview.highlight_analysis() else {
        panic!("HOCON temporary highlights expected");
    };
    assert!(!projected.highlights.is_empty());
    assert!(projected.diagnostics.is_empty());

    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    let raw = |text: &str| format!("\u{feff}{}", text.replace('\n', "\r\n"));
    assert_eq!(fs::read_to_string(&target).unwrap(), raw(valid));

    assert!(f.state.update_text(f.file, invalid.into(), now));
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let status = f.state.model().editor.syntax().unwrap();
    assert!(status.errors > 0);
    let error = status.first_error.unwrap();
    assert_eq!(error.kind, SyntaxDiagnosticKind::InvalidEscape);
    let expected = invalid[..invalid.find("\\q").unwrap()].chars().count() + 1;
    assert_eq!((error.line, error.column), (1, expected));
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), raw(invalid));

    let mut restored = Presentation::new(Localization::russian());
    let effect = restored.load_session(f.state.session_snapshot(Default::default()));
    complete(&mut restored, &f.repo, effect);
    let doc = restored.model().editor.document.unwrap().document;
    assert_eq!(&*doc.text, invalid);
    assert_eq!(doc.analysis().unwrap().format(), SyntaxFormat::Hocon);
    assert_eq!(
        doc.first_error().unwrap().kind,
        SyntaxDiagnosticKind::InvalidEscape
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn scripts_share_revision_bound_analysis_links_and_autosave_without_execution() {
    use crate::domain::script::ScriptKind;
    for (name, kind, initial, invalid, valid) in [
        (
            "start.SH",
            ScriptKind::Shell,
            "#!/bin/bash\n# https://example.com/doc\nprintf '%s' \"https://example.com/value\"\n",
            "#!/bin/bash\n# https://example.com/doc\nif true; then\n echo hello\n",
            "#!/bin/bash\n# https://example.com/doc\nprintf '%s' \"https://example.com/updated\"\n",
        ),
        (
            "start.BAT",
            ScriptKind::Batch,
            "@echo off\nREM https://example.com/doc\necho https://example.com/value\n",
            "@echo off\nREM https://example.com/doc\nif exist file (\n echo hello\n",
            "@echo off\nREM https://example.com/doc\necho https://example.com/updated\n",
        ),
    ] {
        let raw = |text: &str| format!("\u{feff}{}", text.replace('\n', "\r\n"));
        let mut f = EditingFixture::for_file(name, &raw(initial));
        let target = f.root.join(name);
        let now = std::time::Instant::now();
        let document = f.state.model().editor.document.unwrap().document;
        let analysis = document.analysis().unwrap();
        assert_eq!(analysis.format(), SyntaxFormat::Script(kind));
        assert!(analysis.diagnostics().all(|d| !d.kind.is_error()), "{name}");
        assert_eq!(document.links().len(), 1, "{name}");
        assert_eq!(
            &document.text[document.links()[0].clone()],
            "https://example.com/doc"
        );
        assert!(f.state.update_text(f.file, invalid.into(), now));
        let stale = f.state.next_save(now, false).0.unwrap();
        assert!(f.state.update_text(f.file, valid.into(), now));
        f.save(stale).unwrap();
        let model = f.state.model();
        let preview = &model.editor.document.as_ref().unwrap().document;
        assert_eq!(&*preview.text, valid);
        assert!(preview.analysis().is_none());
        // Worker проверял удалённую конструкцию if. При полном замещении
        // строки её новая ошибка не должна появиться даже на один кадр.
        assert!(
            model
                .editor
                .syntax()
                .is_some_and(|s| s.pending && s.errors == 0 && s.first_error.is_none())
        );
        let Some(SyntaxAnalysis::Script(_, projected)) = preview.highlight_analysis() else {
            panic!("script highlights expected");
        };
        assert!(!projected.highlights.is_empty());
        assert!(projected.display_diagnostics().is_empty());
        assert!(projected.diagnostics.is_empty());
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), raw(valid));

        assert!(f.state.update_text(f.file, invalid.into(), now));
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let status = f.state.model().editor.syntax().unwrap();
        assert!(status.errors > 0 || status.uncertain, "{name}");
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), raw(invalid));
    }
}
