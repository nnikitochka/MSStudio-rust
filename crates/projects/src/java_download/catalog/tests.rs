use super::*;

fn linux() -> Platform {
    Platform {
        jdk_os: "linux",
        jdk_arch: "x86_64",
        jre_os: "linux",
        jre_arch: "x64",
    }
}

fn archive(os: &str, arch: &str, version: &str, folder: &str) -> Value {
    serde_json::json!({"os":os,"arch":arch,"version":version,"url":format!("https://github.com/example/{folder}/{version}.tar.gz"),"package_type":"targz","package_root_prefix":"jdk","package_to_java_home_prefix":"","install_folder_name":folder,"archive_size":100,"unpacked_size":200,"sha256":"00".repeat(32)})
}

#[test]
fn exact_feed_platform_filter_vendor_order_and_nearest_other_version() {
    let item = |vendor: &str, version: &str, major: u32, default: bool, archive: Value| serde_json::json!({"vendor":vendor,"product":"OpenJDK","default":default,"jdk_version_major":major,"jdk_version":version,"packages":[archive]});
    let feed = serde_json::json!({"jdks":[
        item("Oracle","27.0.1.1",27,true,archive("linux","x86_64","27.0.1.1","oracle-27")),
        item("Zulu","27.0.0",27,false,archive("linux","x86_64","27.0.0","zulu-27")),
        item("IBM","28.0.0",28,false,archive("linux","x86_64","28.0.0","ibm-28")),
        item("IBM","25.0.1",25,false,archive("linux","x86_64","25.0.1","ibm-25")),
        item("Invalid","27.0.1",27,false,archive("linux","aarch64","27.0.1","invalid-27")),
        item("Bad","27",27,false,archive("linux","x86_64","27","../bad"))
    ]});
    let (packages, recommended) =
        parse_jdk_feed(&serde_json::to_vec(&feed).unwrap(), linux()).unwrap();
    assert_eq!(packages.len(), 4);
    let group = groups(&packages, &[27], &recommended).remove(0);
    assert_eq!(
        group
            .current
            .iter()
            .map(|&index| packages[index].vendor.as_str())
            .collect::<Vec<_>>(),
        ["Oracle OpenJDK", "Zulu OpenJDK"]
    );
    assert_eq!(packages[group.default.unwrap()].version, "27.0.1.1");
    assert_eq!(group.other.len(), 1);
    assert_eq!(packages[group.other[0]].feature, 28);
}

#[test]
fn jre_metadata_requires_official_ga_jre_checksummed_platform_package() {
    let feed = serde_json::json!([{"release_type":"ga","version_data":{"major":21,"openjdk_version":"21.0.13+2"},"binaries":[
        {"architecture":"x64","os":"linux","image_type":"jre","jvm_impl":"hotspot","project":"jdk","heap_size":"normal","package":{"name":"jre.tar.gz","link":"https://github.com/adoptium/example/jre.tar.gz","size":99,"checksum":"ff".repeat(32)}},
        {"architecture":"x64","os":"linux","image_type":"jdk","jvm_impl":"hotspot","project":"jdk","heap_size":"normal","package":{"name":"jdk.tar.gz","link":"https://github.com/adoptium/example/jdk.tar.gz","size":99,"checksum":"ff".repeat(32)}}
    ]}]);
    let packages = parse_jre(&serde_json::to_vec(&feed).unwrap(), 21, linux()).unwrap();
    assert_eq!(packages.len(), 1);
    assert_eq!(packages[0].kind, JavaKind::Jre);
    assert_eq!(packages[0].sha256, [255; 32]);
    assert_eq!(packages[0].unpacked_size, None);
    assert!(parse_jre(b"", 21, linux()).unwrap().is_empty());
}

#[test]
fn default_destination_keeps_occupied_installations_without_filesystem_in_ui() {
    let (packages, recommended) = parse_jdk_feed(&serde_json::to_vec(&serde_json::json!({"jdks":[{"vendor":"Oracle","jdk_version_major":27,"jdk_version":"27","packages":[archive("linux","x86_64","27","jdk-27")]}]})).unwrap(),linux()).unwrap();
    let base = PathBuf::from("fixture-home/.jdks");
    let catalog = JavaCatalog {
        kind: JavaKind::Jdk,
        freshness: Freshness::Live,
        groups: groups(&packages, &[27], &recommended),
        packages,
        features: vec![27],
        default_feature: Some(27),
        default_package: Some(0),
        install_base: Some(base.clone()),
        occupied: vec!["jdk-27".into(), "jdk-27-1".into()],
    };
    assert_eq!(
        catalog.suggested_path(&catalog.packages[0]),
        Some(base.join("jdk-27-2"))
    );
}

#[test]
fn verified_cache_prevents_http_on_restart_retries_only_stale_and_falls_back_only_transient() {
    use std::{
        cell::Cell,
        time::{Duration, UNIX_EPOCH},
    };
    let area = tempfile::tempdir().unwrap();
    let base = Some(area.path().join("data"));
    let cache = Cache::at(base.clone(), "linux", "x86_64");
    let now = UNIX_EPOCH + Duration::from_secs(5_000_000);
    let cancel = AtomicBool::new(false);
    let calls = Cell::new(0);
    let parse =
        |bytes: &[u8]| serde_json::from_slice::<Vec<u32>>(bytes).map_err(|_| Error::Catalog);
    let fetch = || {
        calls.set(calls.get() + 1);
        Ok(b"[21,25]".to_vec())
    };
    let request = CatalogFetch {
        cache: &cache,
        now,
        force: false,
        cancel: &cancel,
    };
    let (value, status) = request
        .get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, fetch)
        .unwrap();
    assert_eq!(value, vec![21, 25]);
    assert_eq!(status, Freshness::Live);
    let reopened = Cache::at(base, "linux", "x86_64");
    let fresh = CatalogFetch {
        cache: &reopened,
        now: now + FRESH - Duration::from_secs(1),
        force: false,
        cancel: &cancel,
    };
    assert_eq!(
        fresh
            .get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, || panic!(
                "fresh snapshot contacted provider"
            ))
            .unwrap()
            .1,
        Freshness::Cached
    );
    assert_eq!(calls.get(), 1);
    let force = CatalogFetch {
        force: true,
        ..fresh
    };
    let (value, status) = force
        .get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, || {
            Err(Error::Dns)
        })
        .unwrap();
    assert_eq!(value, vec![21, 25]);
    assert_eq!(status, Freshness::Stale(Error::Dns));
    assert_eq!(
        force.get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, || Err(
            Error::Tls
        )),
        Err(Error::Tls)
    );
    assert_eq!(
        force.get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, || Ok(
            b"invalid".to_vec()
        )),
        Err(Error::Catalog)
    );
    let expired = CatalogFetch {
        now: now + FRESH,
        force: false,
        ..force
    };
    let (value, status) = expired
        .get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, || {
            Err(Error::Timeout)
        })
        .unwrap();
    assert_eq!(value, vec![21, 25]);
    assert_eq!(status, Freshness::Stale(Error::Timeout));
    let (value, status) = expired
        .get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, || {
            Ok(b"[27]".to_vec())
        })
        .unwrap();
    assert_eq!(value, vec![27]);
    assert_eq!(status, Freshness::Live);
    assert_eq!(
        expired
            .get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, || panic!(
                "successful refresh not stored"
            ))
            .unwrap()
            .0,
        vec![27]
    );
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        expired.get(CacheKey::JreFeatures, 100, parse, Vec::is_empty, || panic!(
            "cancelled request contacted provider"
        )),
        Err(Error::Cancelled)
    );
}

#[test]
fn negative_jre_cache_is_version_scoped_and_expires_after_one_hour() {
    use std::time::{Duration, UNIX_EPOCH};
    let area = tempfile::tempdir().unwrap();
    let cache = Cache::at(Some(area.path().join("data")), "linux", "x86_64");
    let now = UNIX_EPOCH + Duration::from_secs(5_000_000);
    let cancel = AtomicBool::new(false);
    let request = CatalogFetch {
        cache: &cache,
        now,
        force: false,
        cancel: &cancel,
    };
    let parse = |bytes: &[u8]| parse_jre(bytes, 21, linux());
    assert!(
        request
            .get(CacheKey::Jre(21), 100, parse, Vec::is_empty, || Ok(
                Vec::new()
            ))
            .unwrap()
            .0
            .is_empty()
    );
    let fresh = CatalogFetch {
        now: now + NEGATIVE - Duration::from_secs(1),
        ..request
    };
    assert_eq!(
        fresh
            .get(CacheKey::Jre(21), 100, parse, Vec::is_empty, || panic!(
                "fresh negative contacted provider"
            ))
            .unwrap()
            .1,
        Freshness::Cached
    );
    assert_eq!(
        fresh.get(CacheKey::Jre(17), 100, parse, Vec::is_empty, || Err(
            Error::Dns
        )),
        Err(Error::Dns)
    );
    let expired = CatalogFetch {
        now: now + NEGATIVE,
        ..fresh
    };
    assert_eq!(
        expired
            .get(CacheKey::Jre(21), 100, parse, Vec::is_empty, || Ok(
                Vec::new()
            ))
            .unwrap()
            .1,
        Freshness::Live
    );
}
