use std::fs;

use super::super::tests::TestArea;
use super::*;

fn project_with_root() -> (TestArea, Project, ServerRootId, PathBuf) {
    let area = TestArea::new();
    let repository = area.repo();
    let project = repository.create("Import").unwrap();
    let root = area.dir("server");
    let project = repository.add_root(&project.id(), "Main", &root).unwrap();
    (area, project.clone(), project.roots()[0].id(), root)
}

#[test]
fn copies_without_removing_source_and_preserves_relative_target() {
    let (_area, project, root, destination) = project_with_root();
    let target = destination.join("plugins");
    fs::create_dir(&target).unwrap();
    let source = destination.parent().unwrap().join("outside.yml");
    fs::write(&source, "name: imported\n").unwrap();

    let checked = project
        .import_conflicts(
            root,
            Some(Path::new("plugins")),
            std::slice::from_ref(&source),
        )
        .unwrap();
    assert_eq!(checked.count(), 0);
    let ids = project
        .import_files(
            root,
            Some(Path::new("plugins")),
            std::slice::from_ref(&source),
            ImportMode::NoReplace,
        )
        .unwrap();

    assert_eq!(fs::read(&source).unwrap(), b"name: imported\n");
    assert_eq!(
        fs::read(target.join("outside.yml")).unwrap(),
        b"name: imported\n"
    );
    assert_eq!(ids[0].relative_path(), Path::new("plugins/outside.yml"));
}

#[test]
fn rename_and_replace_keep_extension_and_confirm_the_old_file() {
    let (_area, project, root, destination) = project_with_root();
    let source = destination.parent().unwrap().join("archive.tar.gz");
    fs::write(&source, "new").unwrap();
    fs::write(destination.join("archive.tar.gz"), "old").unwrap();
    fs::write(destination.join("archive.tar (1).gz"), "older").unwrap();

    let checked = project
        .import_conflicts(root, None, std::slice::from_ref(&source))
        .unwrap();
    assert_eq!(checked.count(), 1);
    project
        .import_files(
            root,
            None,
            std::slice::from_ref(&source),
            ImportMode::Rename,
        )
        .unwrap();
    assert_eq!(
        fs::read(destination.join("archive.tar (2).gz")).unwrap(),
        b"new"
    );

    let confirmed = project
        .import_conflicts(root, None, std::slice::from_ref(&source))
        .unwrap();
    project
        .import_files(
            root,
            None,
            std::slice::from_ref(&source),
            ImportMode::Replace(confirmed),
        )
        .unwrap();
    assert_eq!(
        fs::read(destination.join("archive.tar.gz")).unwrap(),
        b"new"
    );
    assert_eq!(fs::read(&source).unwrap(), b"new");
}

#[test]
fn refuses_symlinks_and_stale_confirmation_without_mutating_old_data() {
    let (_area, project, root, destination) = project_with_root();
    let source = destination.parent().unwrap().join("source.yml");
    fs::write(&source, "new").unwrap();
    fs::write(destination.join("source.yml"), "old").unwrap();
    let confirmed = project
        .import_conflicts(root, None, std::slice::from_ref(&source))
        .unwrap();
    fs::write(destination.join("source.yml"), "external update").unwrap();
    assert_eq!(
        project.import_files(
            root,
            None,
            std::slice::from_ref(&source),
            ImportMode::Replace(confirmed)
        ),
        Err(ProjectError::ImportDestinationChanged)
    );
    assert_eq!(
        fs::read(destination.join("source.yml")).unwrap(),
        b"external update"
    );

    #[cfg(unix)]
    {
        let link = destination.parent().unwrap().join("source-link");
        std::os::unix::fs::symlink(&source, &link).unwrap();
        assert_eq!(
            project.import_conflicts(root, None, &[link]),
            Err(ProjectError::ImportSourceInvalid)
        );
    }
}

#[test]
fn rejects_target_symlink_and_reserved_cache_directory() {
    let (_area, project, root, destination) = project_with_root();
    let source = destination.parent().unwrap().join("plain.txt");
    fs::write(&source, "data").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(destination.parent().unwrap(), destination.join("link")).unwrap();
    #[cfg(unix)]
    assert_eq!(
        project.import_conflicts(root, Some(Path::new("link")), std::slice::from_ref(&source)),
        Err(ProjectError::ImportTargetInvalid)
    );
    assert_eq!(
        project.import_conflicts(
            root,
            Some(Path::new(".msstudio")),
            std::slice::from_ref(&source)
        ),
        Err(ProjectError::ImportTargetInvalid)
    );
}
