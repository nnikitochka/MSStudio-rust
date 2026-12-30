use std::io::{Cursor, Write};

use super::*;

struct Constants {
    count: u16,
    body: Vec<u8>,
}

impl Constants {
    fn new() -> Self {
        Self {
            count: 1,
            body: Vec::new(),
        }
    }

    fn item(&mut self, tag: u8, data: &[u8]) -> u16 {
        let index = self.count;
        self.count += 1;
        self.body.push(tag);
        self.body.extend_from_slice(data);
        index
    }

    fn utf(&mut self, value: &str) -> u16 {
        self.mutf(value.as_bytes())
    }

    fn mutf(&mut self, bytes: &[u8]) -> u16 {
        let mut data = (bytes.len() as u16).to_be_bytes().to_vec();
        data.extend_from_slice(bytes);
        self.item(1, &data)
    }

    fn class(&mut self, name: &str) -> u16 {
        let name = self.utf(name);
        self.item(7, &name.to_be_bytes())
    }

    fn string(&mut self, value: &str) -> u16 {
        let text = self.utf(value);
        self.item(8, &text.to_be_bytes())
    }

    fn member(&mut self, tag: u8, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class = self.class(owner);
        let name = self.utf(name);
        let descriptor = self.utf(descriptor);
        let name_type = self.item(12, &[name.to_be_bytes(), descriptor.to_be_bytes()].concat());
        self.item(
            tag,
            &[class.to_be_bytes(), name_type.to_be_bytes()].concat(),
        )
    }
}

fn indexed(code: &mut Vec<u8>, opcode: u8, argument: u16) {
    code.push(opcode);
    code.extend_from_slice(&argument.to_be_bytes());
}

fn array_of(pool: &mut Constants, code: &mut Vec<u8>, string: u16) {
    code.push(0x04); // iconst_1
    indexed(code, 0xbd, pool.class("java/lang/String"));
    code.extend_from_slice(&[0x59, 0x03]); // dup, iconst_0
    indexed(code, 0x13, string);
    code.push(0x53); // aastore
}

fn legacy(invoke_api: bool, conditional: bool, malformed_method: bool) -> Vec<u8> {
    let mut pool = Constants::new();
    let class = pool.class("sample/ExampleEffect");
    let parent = pool.class("java/lang/Object");
    let mut code = Vec::new();
    if conditional {
        code.extend_from_slice(&[0x03, 0x99, 0, 3]); // iconst_0, ifeq
    }
    indexed(&mut code, 0x13, class);
    let unrelated = pool.string("unregistered example");
    indexed(&mut code, 0x13, unrelated);
    code.push(0x57); // pop
    let pattern = pool.mutf(b"demo say \xed\xa0\xbd\xed\xb8\x80 %text%");
    let pattern = pool.item(8, &pattern.to_be_bytes());
    array_of(&mut pool, &mut code, pattern);
    let owner = if invoke_api {
        "ch/njol/skript/Skript"
    } else {
        "sample/FakeApi"
    };
    let api = pool.member(
        10,
        owner,
        "registerEffect",
        "(Ljava/lang/Class;[Ljava/lang/String;)V",
    );
    indexed(&mut code, 0xb8, api);
    code.push(0xb1); // return
    let mut methods = vec![("<clinit>", code)];
    if malformed_method {
        methods.push(("registerAfter", vec![0xca]));
    }
    fixture(pool, class, parent, methods, true)
}

fn modern(supplier_first: bool, valid_chain: bool) -> Vec<u8> {
    const REGISTRY: &str = "org/skriptlang/skript/registration/SyntaxRegistry";
    const INFO: &str = "org/skriptlang/skript/registration/SyntaxInfo";
    const BUILDER: &str = "org/skriptlang/skript/registration/SyntaxInfo$Builder";
    let mut pool = Constants::new();
    let class = pool.class("sample/ModernEffect");
    let parent = pool.class("java/lang/Object");
    let mut code = vec![0x2a]; // aload_0
    let field = pool.member(
        9,
        REGISTRY,
        "EFFECT",
        "Lorg/skriptlang/skript/registration/SyntaxRegistry$Key;",
    );
    indexed(&mut code, 0xb2, field);
    indexed(&mut code, 0x13, class);
    let builder = pool.member(
        10,
        INFO,
        "builder",
        "(Ljava/lang/Class;)Lorg/skriptlang/skript/registration/SyntaxInfo$Builder;",
    );
    indexed(&mut code, 0xb8, builder);
    let supplier = pool.member(
        11,
        BUILDER,
        "supplier",
        "(Ljava/util/function/Supplier;)Lorg/skriptlang/skript/registration/SyntaxInfo$Builder;",
    );
    let append_supplier = |code: &mut Vec<u8>| {
        code.push(0x01); // aconst_null
        indexed(code, 0xb9, supplier);
        code.extend_from_slice(&[2, 0]);
    };
    if supplier_first {
        append_supplier(&mut code);
    }
    let pattern = pool.string("demo [1:marked] [:tag] %-text%");
    array_of(&mut pool, &mut code, pattern);
    let patterns = pool.member(
        11,
        BUILDER,
        "addPatterns",
        "([Ljava/lang/String;)Lorg/skriptlang/skript/registration/SyntaxInfo$Builder;",
    );
    indexed(&mut code, 0xb9, patterns);
    code.extend_from_slice(&[2, 0]);
    if !supplier_first {
        append_supplier(&mut code);
    }
    if !valid_chain {
        code.extend_from_slice(&[0x4c, 0x2b]); // astore_1, aload_1
    }
    let build = pool.member(
        11,
        BUILDER,
        "build",
        "()Lorg/skriptlang/skript/registration/SyntaxInfo;",
    );
    indexed(&mut code, 0xb9, build);
    code.extend_from_slice(&[1, 0]);
    let register = pool.member(
        11,
        REGISTRY,
        "register",
        "(Lorg/skriptlang/skript/registration/SyntaxRegistry$Key;Lorg/skriptlang/skript/registration/SyntaxInfo;)V",
    );
    indexed(&mut code, 0xb9, register);
    code.extend_from_slice(&[3, 0, 0xb1]);
    fixture(pool, class, parent, vec![("register", code)], false)
}

fn fixture(
    mut pool: Constants,
    class: u16,
    parent: u16,
    methods: Vec<(&str, Vec<u8>)>,
    docs: bool,
) -> Vec<u8> {
    let code_kind = pool.utf("Code");
    let desc = pool.utf("()V");
    let method_count = methods.len() as u16;
    let mut body = Vec::new();
    for (name, code) in methods {
        let name = pool.utf(name);
        let size = code.len() as u32;
        for value in [0x0008u16, name, desc, 1, code_kind] {
            body.extend_from_slice(&value.to_be_bytes());
        }
        body.extend_from_slice(&(size + 12).to_be_bytes());
        body.extend_from_slice(&[0, 6, 0, 2]);
        body.extend_from_slice(&size.to_be_bytes());
        body.extend_from_slice(&code);
        body.extend_from_slice(&[0, 0, 0, 0]); // нет handlers или attributes
    }

    body.extend_from_slice(&u16::from(docs).to_be_bytes());
    if docs {
        let attributes = pool.utf("RuntimeVisibleAnnotations");
        let name = pool.utf("Lch/njol/skript/doc/Name;");
        let description = pool.utf("Lch/njol/skript/doc/Description;");
        let value = pool.utf("value");
        let title = pool.utf("Synthetic effect");
        let doc = pool.utf("Проверяем документацию.");
        let mut data = vec![0, 2];
        for (annotation, payload) in [(name, title), (description, doc)] {
            for item in [annotation, 1, value] {
                data.extend_from_slice(&item.to_be_bytes());
            }
            data.push(b's');
            data.extend_from_slice(&payload.to_be_bytes());
        }
        body.extend_from_slice(&attributes.to_be_bytes());
        body.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(&data);
    }

    let mut bytes = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52];
    bytes.extend_from_slice(&pool.count.to_be_bytes());
    bytes.extend_from_slice(&pool.body);
    for value in [0x0021u16, class, parent, 0, 0, method_count] {
        bytes.extend_from_slice(&value.to_be_bytes());
    }
    bytes.extend_from_slice(&body);
    bytes
}

fn source() -> CatalogSource {
    CatalogSource::new("Synthetic", "2.3.4").unwrap()
}

#[test]
fn legacy_literal_is_tied_to_exact_registration_and_retains_unicode_metadata() {
    let mut builder = CatalogBuilder::default();
    let source = source();
    assert_eq!(
        builder.add_class(&source, &legacy(false, false, false)),
        ClassOutcome::Inspected { added: 0 },
    );
    assert_eq!(
        builder.add_class(&source, &legacy(true, false, false)),
        ClassOutcome::Inspected { added: 1 },
    );
    let catalog = builder.finish();
    let [definition] = catalog.definitions() else {
        panic!("ожидалось одно подтверждённое объявление");
    };
    assert_eq!(definition.kind, DefinitionKind::Effect);
    assert_eq!(definition.pattern.as_ref(), "demo say 😀 %text%");
    assert_eq!(definition.title.as_ref(), "Synthetic effect");
    assert_eq!(definition.documentation.as_ref(), "Проверяем документацию.");
    assert_eq!(definition.origin.as_ref(), "Synthetic 2.3.4");
    assert_eq!(definition.availability, Availability::LiteralRegistration);
}

#[test]
fn conditional_paths_and_modern_named_registry_are_not_runtime_certification() {
    let mut builder = CatalogBuilder::default();
    let source = source();
    assert_eq!(
        builder.add_class(&source, &modern(false, false)),
        ClassOutcome::Inspected { added: 0 }
    );
    for supplier_first in [true, false] {
        assert_eq!(
            builder.add_class(&source, &modern(supplier_first, true)),
            ClassOutcome::Inspected { added: 1 }
        );
    }
    assert_eq!(
        builder.add_class(&source, &legacy(true, true, false)),
        ClassOutcome::Inspected { added: 1 }
    );
    let catalog = builder.finish();
    assert_eq!(catalog.definitions().len(), 2);
    assert!(
        catalog
            .definitions()
            .iter()
            .all(|d| d.availability == Availability::Conditional)
    );
    assert!(catalog.definitions().iter().any(|d| {
        d.kind == DefinitionKind::Effect && d.pattern.as_ref() == "demo [1:marked] [:tag] %-text%"
    }));
}

#[test]
fn a_malformed_method_retracts_output_and_keeps_spent_input_work() {
    let mut builder = CatalogBuilder::default();
    let source = source();
    let broken = legacy(true, false, true);
    assert_eq!(builder.add_class(&source, &broken), ClassOutcome::Skipped);
    assert!(builder.definitions.is_empty());
    assert_eq!(builder.catalog_bytes, 0);
    assert_eq!(builder.input_bytes, broken.len());
    assert_eq!(builder.classes, 1);
    let intact = legacy(true, false, false);
    for slice in [0, 8, 24, intact.len() - 2] {
        assert_eq!(
            builder.add_class(&source, &intact[..slice]),
            ClassOutcome::Skipped
        );
    }
    assert_eq!(
        builder.add_class(&source, &intact),
        ClassOutcome::Inspected { added: 1 },
    );
}

fn jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(body).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn zip_streaming_ignores_resources_and_reports_oversized_classes() {
    let class = legacy(true, false, false);
    let huge = vec![0; MAX_CLASS_BYTES + 1];
    let bytes = jar(&[
        ("synthetic.txt", &class),
        ("active.class", &class),
        ("huge.class", &huge),
    ]);
    let mut builder = CatalogBuilder::default();
    let report = builder.add_jar(&source(), Cursor::new(bytes)).unwrap();
    assert_eq!(report.inspected_classes, 1);
    assert_eq!(report.contributing_classes, 1);
    assert_eq!(report.skipped_classes, 1);
    assert!(!report.budget_exhausted);
    assert_eq!(builder.finish().definitions().len(), 1);
}

#[test]
fn cancellation_retracts_the_archive_but_does_not_refund_work() {
    let class = legacy(true, false, false);
    let bytes = jar(&[("first.class", &class), ("next.class", &class)]);
    let mut builder = CatalogBuilder::default();
    let mut callbacks = 0;
    let result = builder.add_jar_until(&source(), Cursor::new(bytes), || {
        callbacks += 1;
        callbacks == 3
    });
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    assert_eq!(builder.classes, 1);
    assert!(builder.archive_io > class.len() as u64);
    assert_eq!(builder.catalog_bytes, 0);
    assert!(builder.finish().definitions().is_empty());
}

#[test]
fn archive_footer_is_checked_before_opening_entries() {
    let class = legacy(true, false, false);
    let bytes = jar(&[("active.class", &class)]);
    let mut builder = CatalogBuilder::default();
    let partial = &bytes[..bytes.len() - 3];
    assert!(builder.add_jar(&source(), Cursor::new(partial)).is_err());
    assert_eq!(builder.classes, 0);

    let mut zip64 = bytes;
    let footer = zip64.len() - 22;
    zip64[footer + 10..footer + 12].copy_from_slice(&[0xff; 2]);
    assert!(builder.add_jar(&source(), Cursor::new(zip64)).is_err());
    assert_eq!(builder.classes, 0);
}

#[test]
fn retained_output_limit_is_not_silently_reported_as_complete() {
    let mut builder = CatalogBuilder {
        catalog_bytes: MAX_CATALOG_BYTES - 1,
        ..CatalogBuilder::default()
    };
    assert!(!builder.add_declaration(&source(), DefinitionKind::Effect, "demo", "Demo", ""));
    assert!(builder.is_exhausted());
    assert_eq!(
        builder.add_class(&source(), &legacy(true, false, false)),
        ClassOutcome::BudgetExhausted
    );
}

#[test]
fn exact_documentation_snapshot_retains_hints_but_not_runtime_guarantees() {
    let json = r#"{
      "version": {"major": 2, "minor": 0},
      "source": {"name": "Synthetic", "version": "2.3.4"},
      "effects": [{"name": "Synthetic effect", "patterns": ["demo say 😀 %text%"],
        "description": ["Документированный эффект."], "since": ["2.1"],
        "examples": ["demo say 😀 \"пример\""], "requirements": ["ExampleApi"]}],
      "expressions": [{"name": "Synthetic document-only value", "patterns": ["demo result"],
        "returns": {"id": "text", "name": "Text"}}]
    }"#;
    let mut builder = CatalogBuilder::default();
    let source = source();
    assert_eq!(
        builder.add_documentation_json(
            &CatalogSource::new("Synthetic", "2.3.5").unwrap(),
            "snapshot",
            json.as_bytes(),
        ),
        Err(DocumentationError::DifferentSource),
    );
    assert_eq!(
        builder
            .add_documentation_json(&source, "snapshot", json.as_bytes())
            .unwrap(),
        DocumentationReport {
            added_patterns: 2,
            partial: false
        },
    );
    assert_eq!(
        builder.add_class(&source, &legacy(true, false, false)),
        ClassOutcome::Inspected { added: 1 },
    );
    let catalog = builder.finish();
    let [same, documented] = catalog.definitions() else {
        panic!("совпадающая строка должна быть объединена без потери документации");
    };
    assert_eq!(same.availability, Availability::LiteralRegistration);
    assert_eq!(same.title.as_ref(), "Synthetic effect");
    assert_eq!(same.documentation.as_ref(), "Документированный эффект.");
    let metadata = same.metadata.as_ref().unwrap();
    assert_eq!(metadata.since.as_ref(), "2.1");
    assert_eq!(
        metadata.pattern_source,
        DocumentationPatternSource::CleanedExport
    );
    assert_eq!(metadata.requirements[0].as_ref(), "ExampleApi");
    assert!(metadata.examples[0].contains("пример"));
    assert_eq!(documented.availability, Availability::Conditional);
    assert_eq!(
        documented.metadata.as_ref().unwrap().returns.as_deref(),
        Some("Text")
    );
}

#[test]
fn documented_pack_requires_an_exact_safe_filename_and_preserves_its_tag() {
    let source = CatalogSource::new("Synthetic", "2.7.0-beta3").unwrap();
    assert_eq!(
        source.documentation_filename().as_deref(),
        Some("Synthetic@2.7.0-beta3.json")
    );
    assert!(
        CatalogSource::new("../Synthetic", "2.7.0")
            .unwrap()
            .documentation_filename()
            .is_none()
    );
    let json = r#"{
      "schema": "msstudio.skript.catalog.v1",
      "source": {"name": "Synthetic", "version": "2.7.0-beta3", "tag": "v2.7.0-beta3", "license":"Synthetic",
                 "artifact_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
      "effects": [{"name": "Versioned effect", "patterns": ["demo [:legacy] effect"]}]
    }"#;
    let mut builder = CatalogBuilder::default();
    assert!(
        builder
            .add_documentation_json(&source, "local fixture", json.as_bytes())
            .is_ok()
    );
    let catalog = builder.finish();
    let definition = &catalog.definitions()[0];
    let docs = definition.metadata.as_ref().unwrap();
    assert_eq!(definition.pattern.as_ref(), "demo [:legacy] effect");
    assert_eq!(
        docs.pattern_source,
        DocumentationPatternSource::ReleaseSnapshot
    );
    assert_eq!(docs.source_tag.as_deref(), Some("v2.7.0-beta3"));
    assert_eq!(docs.release_sha256.as_ref().unwrap().len(), 64);
}

#[test]
fn pinned_manifest_does_not_read_an_unlisted_or_tampered_snapshot() {
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    struct Directory(PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let directory = Directory(std::env::temp_dir().join(format!(
        "msstudio-skript-catalog-test-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed),
    )));
    fs::create_dir(&directory.0).unwrap();
    let source = source();
    let name = source.documentation_filename().unwrap();
    let file = directory.0.join(&name);
    let bytes = br#"{
      "schema":"msstudio.skript.literal-registry.v1",
      "source":{"name":"Synthetic","version":"2.3.4",
                "artifact_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
      "effects":[{"name":"Sample","patterns":["demo say %text%"],"conditional":false}]
    }"#;
    fs::write(&file, bytes).unwrap();
    let sha256 = super::documentation::hex_digest(bytes);
    let entry = serde_json::json!({
        "name":"Synthetic", "version":"2.3.4", "file":name, "sha256":sha256,
    });
    let manifest = serde_json::json!([entry]).to_string();
    let (catalog, report) =
        load_documentation_catalog(&directory.0, std::slice::from_ref(&source), &manifest);
    assert_eq!(report.loaded_sources, 1);
    assert_eq!(
        catalog.definitions()[0].availability,
        Availability::SnapshotRegistration
    );
    let mut unpinned = CatalogBuilder::default();
    unpinned
        .add_documentation_json(&source, "in-memory", bytes)
        .unwrap();
    assert_eq!(
        unpinned.finish().definitions()[0].availability,
        Availability::Conditional
    );

    let (catalog, report) =
        load_documentation_catalog(&directory.0, std::slice::from_ref(&source), "[]");
    assert_eq!(report.missing_sources, 1);
    assert!(catalog.definitions().is_empty());

    fs::write(&file, b"tampered").unwrap();
    let (catalog, report) = load_documentation_catalog(&directory.0, &[source], &manifest);
    assert_eq!(report.rejected_sources, 1);
    assert!(report.partial);
    assert!(catalog.definitions().is_empty());
}

#[test]
#[ignore = "требуется локально собранный пакет официальных источников"]
fn release_catalog_probe_uses_one_bounded_exact_profile() {
    let path = std::env::var_os("MSSTUDIO_TEST_SKRIPT_CATALOG_DIR")
        .unwrap()
        .into();
    let path: std::path::PathBuf = path;
    let manifest = std::fs::read_to_string(path.join("manifest.json")).unwrap();
    let sources = [
        CatalogSource::new("Skript", "2.7.2").unwrap(),
        CatalogSource::new("skript-reflect", "2.4-dev1").unwrap(),
        CatalogSource::new("SkBee", "2.11.0").unwrap(),
    ];
    let begin = std::time::Instant::now();
    let (catalog, report) = load_documentation_catalog(&path, &sources, &manifest);
    assert_eq!(report.loaded_sources, 3);
    assert!(!report.partial, "{report:?}");
    assert!(catalog.definitions().len() >= 1_400);
    assert!(
        catalog
            .definitions()
            .iter()
            .any(|d| d.origin.as_ref() == "SkBee 2.11.0")
    );
    assert!(
        catalog
            .definitions()
            .iter()
            .any(|d| d.origin.as_ref() == "skript-reflect 2.4-dev1")
    );
    eprintln!(
        "Определений: {}; однократное чтение и нормализация: {:?}",
        catalog.definitions().len(),
        begin.elapsed(),
    );
}

#[test]
#[ignore = "требуется путь к локальному разрешённому JAR"]
fn local_archive_probe_does_not_execute_class_code() {
    let path = std::env::var_os("MSSTUDIO_TEST_SKRIPT_ARCHIVE").unwrap();
    let mut builder = CatalogBuilder::default();
    let begin = std::time::Instant::now();
    let report = builder
        .add_jar(&source(), std::fs::File::open(path).unwrap())
        .unwrap();
    assert!(report.contributing_classes > 0);
    assert_eq!(report.skipped_classes, 0);
    assert!(!report.budget_exhausted);
    let charged = builder.catalog_bytes;
    let catalog = builder.finish();
    eprintln!(
        "{report:?}; объявлений: {}; бюджет каталога: {charged} байт; время: {:?}",
        catalog.definitions().len(),
        begin.elapsed(),
    );
}

#[test]
fn streamed_snapshot_rolls_back_late_failure_and_shares_provenance_by_pack() {
    let source = source();
    let mut builder = CatalogBuilder::default();
    let broken = br#"{
      "version":{"major":2}, "source":{"name":"Synthetic","version":"2.3.4"},
      "effects":[{"name":"First","patterns":["demo valid"]},{"name":"Broken","patterns":123}]
    }"#;
    assert_eq!(
        builder.add_documentation_json(&source, "broken", broken),
        Err(DocumentationError::InvalidJson),
    );
    assert!(builder.definitions.is_empty());
    assert_eq!(builder.catalog_bytes, 0);
    assert_eq!(builder.documentation_input_bytes, broken.len());

    let intact = br#"{
      "effects":[{"name":"First","patterns":["demo good"]},{"name":"Second","patterns":["demo another"]}],
      "version":{"major":2}, "source":{"name":"Synthetic","version":"2.3.4"}
    }"#;
    assert_eq!(
        builder
            .add_documentation_json(&source, "intact", intact)
            .unwrap()
            .added_patterns,
        2,
    );
    let catalog = builder.finish();
    let [first, second] = catalog.definitions() else {
        panic!("обе записи должны выжить после разбора заголовка в конце файла");
    };
    assert!(Arc::ptr_eq(
        &first.metadata.as_ref().unwrap().provenance,
        &second.metadata.as_ref().unwrap().provenance,
    ));
}
