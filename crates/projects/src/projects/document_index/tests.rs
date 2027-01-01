use super::*;
use crate::projects::tests::TestArea;
use std::fs;

#[test]
fn workspace_is_not_the_entire_build_or_all_sk_files() {
    for p in [
        "plugins/Skript/scripts/on.sk",
        "plugins/Skript/scripts/вложенный/ON.SK",
    ] {
        assert!(is_enabled_skript(Path::new(p)), "{p}");
    }
    for p in [
        "foo.sk",
        "plugins/Skript/config.sk",
        "plugins/Skript/aliases/a.sk",
        "plugins/Skript/scripts/.old/a.sk",
        "plugins/Skript/scripts/-folder/a.sk",
        "plugins/Skript/scripts/-off.sk",
        "plugins/Skript/scripts/a.txt",
        "/plugins/Skript/scripts/a.sk",
        "plugins/Skript/scripts/../outside.sk",
    ] {
        assert!(!is_enabled_skript(Path::new(p)), "{p}");
    }
}

#[test]
fn neutral_project_does_not_create_cache_or_start_parser() {
    let area = TestArea::new();
    let root = area.dir("no_workspace");
    let cache = FactCache::for_workspace("signed-fixture", "2.12");
    let paths = [
        PathBuf::from("server.sk"),
        PathBuf::from("plugins/Skript/scripts/-x.sk"),
    ];
    let stats = cache
        .refresh_paths::<()>(&root, &paths, true, |_, _| panic!(), || false)
        .unwrap();
    assert_eq!(stats, IndexStats::default());
    assert!(!root.join(".msstudio").exists());
}

#[test]
fn reuses_only_matching_provider_profile_file_and_retries_provider_failure() {
    let area = TestArea::new();
    let root = area.dir("two_scripts");
    let dirs = root.join("plugins/Skript/scripts");
    fs::create_dir_all(&dirs).unwrap();
    let paths = ["first.sk", "nested.sk"].map(|s| Path::new("plugins/Skript/scripts").join(s));
    for path in &paths {
        fs::write(root.join(path), "symbol").unwrap();
    }
    let cache = FactCache::for_workspace("fingerprint-1", "2.12");
    let mut seen = Vec::new();
    assert_eq!(
        cache
            .refresh_paths(
                &root,
                &paths,
                true,
                |path, s| {
                    seen.push(path.to_owned());
                    Some(s.to_owned())
                },
                || false
            )
            .unwrap()
            .parsed,
        2
    );
    seen.sort();
    assert_eq!(seen, paths);
    assert_eq!(
        cache
            .refresh_paths::<String>(&root, &paths, true, |_, _| panic!(), || false)
            .unwrap()
            .unchanged,
        2
    );
    fs::write(root.join(&paths[1]), "changed-symbol").unwrap();
    let failed = cache
        .update_paths::<String>(&root, &paths[1..], |_, _| None, || false)
        .unwrap();
    assert_eq!(failed.skipped, 1);
    assert!(cache.load::<String>(&root, &paths[1]).unwrap().is_none());
    assert_eq!(
        cache
            .update_paths(&root, &paths[1..], |_, s| Some(s.to_owned()), || false)
            .unwrap()
            .parsed,
        1
    );
    assert_eq!(
        cache.load::<String>(&root, &paths[1]).unwrap().as_deref(),
        Some("changed-symbol")
    );
    for (fingerprint, profile) in [("fingerprint-2", "2.12"), ("fingerprint-1", "2.11")] {
        assert!(
            FactCache::for_workspace(fingerprint, profile)
                .load::<String>(&root, &paths[0])
                .unwrap()
                .is_none()
        );
    }
    fs::remove_file(root.join(&paths[0])).unwrap();
    assert_eq!(
        cache
            .refresh_paths::<String>(&root, &paths[1..], true, |_, _| panic!(), || false)
            .unwrap()
            .removed,
        1
    );
}
