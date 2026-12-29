use super::*;
use crate::projects::tests::TestArea;
use std::fs;

fn facts(source: &str) -> Option<String> {
    source.split_once('=').map(|(key, _)| key.to_owned())
}

fn row(name: &str) -> PathBuf {
    PathBuf::from(name)
}

#[test]
fn no_hocon_does_not_create_cache_or_call_parser() {
    let area = TestArea::new();
    let root = area.dir("empty");
    fs::write(root.join("config.yaml"), "one: 2").unwrap();
    let stats = refresh_paths(
        &root,
        &[row("config.yaml")],
        true,
        1,
        |_: &str| -> Option<()> { panic!() },
        || false,
    )
    .unwrap();
    assert_eq!(stats, IndexStats::default());
    assert!(!root.join(".msstudio").exists());
}

#[test]
fn cold_warm_single_change_and_single_watch_for_256_documents() {
    let area = TestArea::new();
    let root = area.dir("game");
    let paths = (0..256)
        .map(|n| row(&format!("menu-{n}.conf")))
        .collect::<Vec<_>>();
    for file in &paths {
        fs::write(
            root.join(file),
            "material=secret_value_must_never_be_cached",
        )
        .unwrap();
    }
    let scan = || refresh_paths(&root, &paths, true, 1, facts, || false).unwrap();
    assert_eq!(scan().parsed, 256);
    assert_eq!(
        scan(),
        IndexStats {
            unchanged: 256,
            ..Default::default()
        }
    );
    fs::write(
        root.join(&paths[92]),
        "materials=secret_value_must_never_be_cached",
    )
    .unwrap();
    assert_eq!(
        scan(),
        IndexStats {
            parsed: 1,
            shards_read: 1,
            unchanged: 255,
            ..Default::default()
        }
    );
    fs::write(
        root.join(&paths[92]),
        "items=secret_value_must_never_be_cached",
    )
    .unwrap();
    assert_eq!(load::<String>(&root, &paths[92], 1).unwrap(), None);
    assert_eq!(
        update_paths(&root, &paths[92..93], 1, facts, || false).unwrap(),
        IndexStats {
            parsed: 1,
            shards_read: 1,
            ..Default::default()
        }
    );
    assert_eq!(
        load::<String>(&root, &paths[92], 1).unwrap().as_deref(),
        Some("items")
    );
    assert_eq!(load::<String>(&root, &paths[92], 2).unwrap(), None);
    for entry in fs::read_dir(root.join(".msstudio")).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        assert!(
            !bytes
                .windows(19)
                .any(|window| window == b"secret_value_must_n")
        );
    }
}

#[test]
fn incomplete_snapshot_preserves_rows_and_complete_snapshot_removes_last() {
    let area = TestArea::new();
    let root = area.dir("game");
    let paths = [row("a.conf"), row("b.HOCON")];
    for file in &paths {
        fs::write(root.join(file), "name=42").unwrap();
    }
    refresh_paths(&root, &paths, true, 1, facts, || false).unwrap();
    refresh_paths(&root, &paths[..1], false, 1, facts, || false).unwrap();
    assert_eq!(
        load::<String>(&root, &paths[1], 1).unwrap().as_deref(),
        Some("name")
    );
    fs::remove_file(root.join(&paths[0])).unwrap();
    assert_eq!(
        update_paths(&root, &paths[..1], 1, facts, || false)
            .unwrap()
            .removed,
        1
    );
    fs::remove_file(root.join(&paths[1])).unwrap();
    assert_eq!(
        refresh_paths(&root, &[], true, 1, facts, || false)
            .unwrap()
            .removed,
        1
    );
}

#[test]
fn corrupted_record_and_copied_cache_rebuild_without_stale_result() {
    let area = TestArea::new();
    let root = area.dir("first");
    let other = area.dir("second");
    let name = row("material.conf");
    fs::write(root.join(&name), "key=private").unwrap();
    let refresh = |root: &Path| {
        refresh_paths(root, std::slice::from_ref(&name), true, 1, facts, || false).unwrap()
    };
    refresh(&root);
    let shard_name = format!("hocon-index-v1-{:02x}.dat", bucket(&key(&name)));
    let cache = root.join(".msstudio").join(&shard_name);
    let other_cache = area.dir("second/.msstudio");
    fs::hard_link(root.join(&name), other.join(&name)).unwrap();
    fs::copy(&cache, other_cache.join(&shard_name)).unwrap();
    assert_eq!(load::<String>(&other, &name, 1).unwrap(), None);
    // Даже при одинаковом FileStamp (hardlink) кэш чужого корня не принимается.
    refresh(&root);
    fs::copy(&cache, other_cache.join(&shard_name)).unwrap();
    assert_eq!(load::<String>(&other, &name, 1).unwrap(), None);
    assert_eq!(refresh(&other).parsed, 1);
    let mut broken = fs::read(&cache).unwrap();
    let at = broken.len() / 2;
    broken[at] ^= 1;
    fs::write(cache, broken).unwrap();
    assert_eq!(load::<String>(&root, &name, 1).unwrap(), None);
    assert_eq!(refresh(&root).parsed, 1);
}

#[cfg(unix)]
#[test]
fn links_never_escape_root_and_cancellation_does_not_replace_record() {
    use std::os::unix::fs::symlink;
    let area = TestArea::new();
    let root = area.dir("root");
    let other = area.dir("private");
    fs::write(other.join("off.conf"), "external=secret").unwrap();
    symlink(&other, root.join("alias")).unwrap();
    let paths = [
        row("../private/off.conf"),
        row("alias/off.conf"),
        row("own.conf"),
    ];
    fs::write(root.join("own.conf"), "x=ok").unwrap();
    let result = refresh_paths(&root, &paths, true, 1, facts, || false).unwrap();
    assert_eq!(result.parsed, 1);
    assert!(load::<String>(&root, &paths[0], 1).unwrap().is_none());
    assert!(load::<String>(&root, &paths[1], 1).unwrap().is_none());
    assert_eq!(
        refresh_paths(&root, &[], true, 1, facts, || true)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(
        load::<String>(&root, &paths[2], 1).unwrap().as_deref(),
        Some("x")
    );
}

#[test]
fn batch_keeps_document_versions_and_can_stop_before_more_shards() {
    let area = TestArea::new();
    let root = area.dir("batch");
    let paths = ["first.conf", "second.conf", "third.conf"].map(row);
    for path in &paths {
        fs::write(root.join(path), "field=value").unwrap();
    }
    refresh_paths(&root, &paths, true, 1, facts, || false).unwrap();
    fs::write(root.join(&paths[1]), "changed_field=value").unwrap();
    let mut seen = std::collections::BTreeMap::new();
    visit_loaded(&root, &paths, 1, |path, value: Option<String>| {
        seen.insert(path.to_owned(), value);
        true
    })
    .unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[&paths[0]].as_deref(), Some("field"));
    assert_eq!(seen[&paths[1]], None);
    assert_eq!(seen[&paths[2]].as_deref(), Some("field"));
    let mut n = 0;
    visit_loaded::<String>(&root, &paths, 1, |_, _| {
        n += 1;
        false
    })
    .unwrap();
    assert_eq!(n, 1);
}
