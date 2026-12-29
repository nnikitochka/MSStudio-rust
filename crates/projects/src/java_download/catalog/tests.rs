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
        packages_complete: true,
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

fn fixture_jdk() -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "jdks": [{
            "vendor": "Fixture", "jdk_version_major": 21, "jdk_version": "21",
            "packages": [archive("linux", "x86_64", "21", "fixture-21")]
        }]
    }))
    .unwrap()
}

fn fixture_features(features: &[u32], lts: u32) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "available_releases": features,
        "most_recent_lts": lts
    }))
    .unwrap()
}

fn fixture_jre(version: u32) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!([{
        "release_type": "ga",
        "version_data": { "major": version, "openjdk_version": format!("{version}.0.1+2") },
        "binaries": [{
            "architecture": "x64", "os": "linux", "image_type": "jre",
            "jvm_impl": "hotspot", "project": "jdk", "heap_size": "normal",
            "package": {
                "name": "jre.tar.gz", "link": "https://github.com/adoptium/example/jre.tar.gz",
                "size": 99, "checksum": "ff".repeat(32)
            }
        }]
    }]))
    .unwrap()
}

#[test]
fn preview_reads_fresh_or_expired_verified_jdk_without_network_and_rejects_old_record() {
    use super::super::cache::MAX_STALE;
    use std::time::{Duration, UNIX_EPOCH};
    let area = tempfile::tempdir().unwrap();
    let base = area.path().join("data");
    let cache = Cache::at(Some(base.clone()), "linux", "x86_64");
    let now = UNIX_EPOCH + Duration::from_secs(5_000_000);
    let cancel = AtomicBool::new(false);
    let request = CatalogFetch {
        cache: &cache,
        force: false,
        now,
        cancel: &cancel,
    };
    assert!(
        assemble(JavaKind::Jdk, None, linux(), &request, None, None)
            .unwrap()
            .is_none()
    );
    assert!(
        !base.exists(),
        "cached-only miss must not create data directory"
    );

    let data = fixture_jdk();
    cache.write(CacheKey::Jdk, &data, FEED_LIMIT, now);
    let fresh = assemble(JavaKind::Jdk, None, linux(), &request, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(fresh.freshness, Freshness::Cached);
    assert!(fresh.packages_complete);
    assert_eq!(fresh.packages.len(), 1);
    assert_eq!(fresh.default_feature, Some(21));
    let expired = CatalogFetch {
        now: now + FRESH,
        ..request
    };
    let stale = assemble(JavaKind::Jdk, None, linux(), &expired, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(stale.freshness, Freshness::Expired);
    assert!(stale.packages_complete);
    assert_eq!(stale.packages, fresh.packages);
    let too_old = CatalogFetch {
        now: now + MAX_STALE + Duration::from_secs(1),
        ..expired
    };
    assert!(
        assemble(JavaKind::Jdk, None, linux(), &too_old, None, None)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        cache.read(CacheKey::Jdk, FEED_LIMIT, now).unwrap().age,
        Duration::ZERO,
        "preview must not rewrite TTL"
    );
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        assemble(JavaKind::Jdk, None, linux(), &too_old, None, None),
        Err(Error::Cancelled)
    );
}

#[test]
fn preview_partial_jre_is_distinct_from_cached_negative_and_expired_negative() {
    use std::time::{Duration, UNIX_EPOCH};
    let area = tempfile::tempdir().unwrap();
    let cache = Cache::at(Some(area.path().join("data")), "linux", "x86_64");
    let now = UNIX_EPOCH + Duration::from_secs(5_000_000);
    let cancel = AtomicBool::new(false);
    let request = CatalogFetch {
        cache: &cache,
        force: false,
        now,
        cancel: &cancel,
    };
    cache.write(
        CacheKey::JreFeatures,
        &fixture_features(&[17, 21, 25], 25),
        INFO_LIMIT,
        now,
    );
    let partial = assemble(JavaKind::Jre, Some(21), linux(), &request, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(partial.freshness, Freshness::Cached);
    assert_eq!(partial.features, [25, 21, 17]);
    assert_eq!(partial.default_feature, Some(21));
    assert!(partial.packages.is_empty());
    assert!(!partial.packages_complete);
    assert_eq!(partial.default_package, None);

    // Empty payload comes only from confirmed absent provider response.
    cache.write(CacheKey::Jre(21), b"", FEED_LIMIT, now);
    let negative = assemble(JavaKind::Jre, Some(21), linux(), &request, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(negative.freshness, Freshness::Cached);
    assert!(negative.packages_complete);
    assert!(negative.packages.is_empty());
    let expired = CatalogFetch {
        now: now + NEGATIVE,
        ..request
    };
    let expired_negative = assemble(JavaKind::Jre, Some(21), linux(), &expired, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(expired_negative.freshness, Freshness::Expired);
    assert!(expired_negative.packages_complete);

    let different = assemble(JavaKind::Jre, Some(17), linux(), &expired, None, None)
        .unwrap()
        .unwrap();
    assert!(
        !different.packages_complete,
        "negative cache must remain version scoped"
    );
    assert_eq!(different.default_feature, Some(17));
}

#[test]
fn combined_preview_freshness_prefers_expired_or_error_over_cached_component() {
    use std::time::{Duration, UNIX_EPOCH};
    let area = tempfile::tempdir().unwrap();
    let cache = Cache::at(Some(area.path().join("data")), "linux", "x86_64");
    let now = UNIX_EPOCH + Duration::from_secs(5_000_000);
    let cancel = AtomicBool::new(false);
    let later = now + FRESH;
    let request = CatalogFetch {
        cache: &cache,
        force: false,
        now: later,
        cancel: &cancel,
    };
    cache.write(
        CacheKey::JreFeatures,
        &fixture_features(&[21, 25], 25),
        INFO_LIMIT,
        now,
    );
    cache.write(CacheKey::Jre(21), &fixture_jre(21), FEED_LIMIT, later);
    let features_expired = assemble(JavaKind::Jre, Some(21), linux(), &request, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(features_expired.freshness, Freshness::Expired);
    assert!(features_expired.packages_complete);
    assert_eq!(features_expired.packages.len(), 1);

    cache.write(
        CacheKey::JreFeatures,
        &fixture_features(&[21, 25], 25),
        INFO_LIMIT,
        later,
    );
    cache.write(CacheKey::Jre(21), &fixture_jre(21), FEED_LIMIT, now);
    let assets_expired = assemble(JavaKind::Jre, Some(21), linux(), &request, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(assets_expired.freshness, Freshness::Expired);
    assert!(assets_expired.packages_complete);

    let provider = |url: &str, _: &[&str], _: u64, _: bool| {
        assert!(
            url.contains("/feature_releases/21/"),
            "fresh info requires no request"
        );
        Err(Error::Timeout)
    };
    let stale = assemble(
        JavaKind::Jre,
        Some(21),
        linux(),
        &request,
        Some(&provider),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(stale.freshness, Freshness::Stale(Error::Timeout));
    assert_eq!(
        combined(Freshness::Stale(Error::Dns), Freshness::Expired),
        Freshness::Stale(Error::Dns)
    );
    assert_eq!(
        combined(Freshness::Expired, Freshness::Live),
        Freshness::Expired
    );
}

#[test]
fn refreshed_feature_catalog_does_not_replace_removed_explicit_major_with_lts() {
    use std::{
        cell::Cell,
        time::{Duration, UNIX_EPOCH},
    };
    let area = tempfile::tempdir().unwrap();
    let cache = Cache::at(Some(area.path().join("data")), "linux", "x86_64");
    let now = UNIX_EPOCH + Duration::from_secs(5_000_000);
    let cancel = AtomicBool::new(false);
    let request = CatalogFetch {
        cache: &cache,
        force: true,
        now,
        cancel: &cancel,
    };
    cache.write(
        CacheKey::JreFeatures,
        &fixture_features(&[17, 21], 21),
        INFO_LIMIT,
        now,
    );
    cache.write(CacheKey::Jre(17), &fixture_jre(17), FEED_LIMIT, now);
    let preview = assemble(JavaKind::Jre, Some(17), linux(), &request, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(preview.default_feature, Some(17));
    assert_eq!(preview.packages.len(), 1);

    let calls = Cell::new(0);
    let provider = |url: &str, _: &[&str], _: u64, _: bool| {
        calls.set(calls.get() + 1);
        assert_eq!(
            url, JRE_FEATURES,
            "no package download for removed major or incorrect LTS"
        );
        Ok(fixture_features(&[21, 25], 25))
    };
    let refreshed = assemble(
        JavaKind::Jre,
        Some(17),
        linux(),
        &request,
        Some(&provider),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(refreshed.default_feature, Some(17));
    assert_eq!(refreshed.default_package, None);
    assert_eq!(refreshed.features, [25, 21]);
    assert!(refreshed.packages_complete);
    assert!(refreshed.packages.is_empty());
    assert_eq!(refreshed.freshness, Freshness::Live);

    let preview = assemble(JavaKind::Jre, Some(17), linux(), &request, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(preview.default_feature, Some(17));
    assert!(preview.packages_complete);
    assert!(preview.packages.is_empty());
    assert_eq!(
        assemble(
            JavaKind::Jre,
            Some(100),
            linux(),
            &request,
            Some(&provider),
            None
        ),
        Err(Error::Catalog)
    );
    assert_eq!(calls.get(), 1);
}
