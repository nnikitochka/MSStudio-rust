use super::*;
use crate::projects::tests::TestArea;
use std::fs;

#[test]
fn project_reads_only_candidate_files_without_mutating_sources() {
    let area = TestArea::new();
    let repo = area.repo();
    let root = area.dir("nbt-root");
    let project = repo.create("NBT").unwrap();
    let project = repo.add_root(&project.id(), "server", &root).unwrap();
    let root_id = project.roots()[0].id();
    let id = |name: &str| ProjectFileId::new(root_id, name.into());
    let bytes = [10, 0, 0, 0];
    for name in ["level.dat", "level.dat_old", "demo.nbt"] {
        fs::write(root.join(name), bytes).unwrap();
        assert!(project.probe_nbt(&id(name)).unwrap());
        assert_eq!(
            project.read_nbt(&id(name)).unwrap().unwrap().node_count(),
            1
        );
        assert_eq!(fs::read(root.join(name)).unwrap(), bytes);
    }
    fs::write(root.join("notes.dat"), "\nnot NBT").unwrap();
    assert!(project.probe_nbt(&id("notes.dat")).unwrap());
    assert!(project.read_nbt(&id("notes.dat")).unwrap().is_err());
    assert!(!project.probe_nbt(&id("level.mca")).unwrap());
    assert!(project.read_nbt(&id("../outside.nbt")).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("level.dat"), root.join("link.nbt")).unwrap();
        assert!(project.read_nbt(&id("link.nbt")).is_err());
    }
}
