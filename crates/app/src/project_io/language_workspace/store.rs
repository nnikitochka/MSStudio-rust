//! Память worker ограничена количеством файлов, символов и размером строк.
//! При неполноте ничего не угадываем: положительные факты остаются подсказками,
//! но неоднозначные внешние ссылки нельзя использовать как переходы.
use super::{Batch, WorkspaceFile, WorkspaceSymbols};
use crate::{
    domain::projects::{ProjectError, document_index::FactCache},
    workspace::{HoconDependencyVersion, TextEncoding, language_inventory::MAX_FILES},
};
use msstudio_extensions::language as wire;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

type Record = ([u8; 32], wire::DocumentSymbols);
const MAX_ITEMS: usize = 16_384;
const MAX_MEMORY: usize = 4_000_000;

#[derive(Clone, Copy, Default)]
struct Cost {
    items: usize,
    bytes: usize,
}

impl Cost {
    fn accepts(&self, add: Self) -> bool {
        self.items.saturating_add(add.items) <= MAX_ITEMS
            && self.bytes.saturating_add(add.bytes) <= MAX_MEMORY
    }

    fn add(&mut self, add: Self) {
        self.items += add.items;
        self.bytes += add.bytes;
    }
}

fn cost(path: &Path, facts: &wire::DocumentSymbols) -> Option<Cost> {
    if facts.declarations.len() > wire::MAX_FUNCTION_DECLARATIONS
        || facts.calls.len() > wire::MAX_FUNCTION_CALLS
    {
        return None;
    }
    let mut bytes = path.as_os_str().len()
        + size_of::<WorkspaceFile>()
        + 128
        + facts.declarations.capacity() * size_of::<wire::FunctionDeclaration>()
        + facts.calls.capacity() * size_of::<wire::FunctionCall>();
    for d in &facts.declarations {
        if d.name.len() > wire::MAX_FUNCTION_NAME
            || d.signature.len() > wire::MAX_FUNCTION_SIGNATURE
            || d.parameters.len() > wire::MAX_FUNCTION_PARAMETERS
            || d.range.end as usize > wire::MAX_DOCUMENT_BYTES
            || d.range.end.checked_sub(d.range.start).map(|n| n as usize) != Some(d.name.len())
            || d.name.is_empty()
        {
            return None;
        }
        bytes += d.name.capacity()
            + d.signature.capacity()
            + d.parameters.capacity() * size_of::<wire::FunctionParameter>();
        for p in &d.parameters {
            if p.kind.len() > wire::MAX_FUNCTION_TYPE {
                return None;
            }
            bytes += p.kind.capacity();
        }
    }
    for c in &facts.calls {
        if c.name.len() > wire::MAX_FUNCTION_NAME
            || c.arguments.len() > wire::MAX_FUNCTION_PARAMETERS
            || c.range.end as usize > wire::MAX_DOCUMENT_BYTES
            || c.range.end.checked_sub(c.range.start).map(|n| n as usize) != Some(c.name.len())
            || c.name.is_empty()
        {
            return None;
        }
        bytes += c.name.capacity() + c.arguments.capacity() * size_of::<String>();
        for a in &c.arguments {
            if a.len() > wire::MAX_FUNCTION_TYPE {
                return None;
            }
            bytes += a.capacity();
        }
    }
    Some(Cost {
        items: facts.declarations.len() + facts.calls.len(),
        bytes,
    })
}

#[derive(Clone)]
struct Entry {
    file: WorkspaceFile,
    cost: Cost,
}

pub(super) struct Store {
    cache: FactCache,
    disk: BTreeMap<Arc<Path>, Entry>,
    unknown: BTreeSet<Arc<Path>>,
    inventory_complete: bool,
    open: BTreeMap<Arc<Path>, Entry>,
}

impl Store {
    pub fn new(fingerprint: &str, profile: &str) -> Self {
        Self {
            cache: FactCache::for_workspace(fingerprint, profile),
            disk: BTreeMap::new(),
            unknown: BTreeSet::new(),
            inventory_complete: false,
            open: BTreeMap::new(),
        }
    }

    pub fn apply(
        &mut self,
        root: &Path,
        batch: Batch,
        stop: &AtomicBool,
        mut index: impl FnMut(&str) -> io::Result<wire::DocumentSymbols>,
    ) -> Result<WorkspaceSymbols, ProjectError> {
        let cancelled = || stop.load(Ordering::Acquire);
        let gone = || ProjectError::Io(io::ErrorKind::Interrupted);
        let io_error = |e: io::Error| ProjectError::Io(e.kind());
        if cancelled() {
            return Err(gone());
        }
        if let Some(changes) = batch.changes {
            let mut failed = None;
            let mut parse = |_: &Path, raw: &str| {
                if failed.is_some() {
                    return None;
                }
                let normal = TextEncoding::detect(raw).decode_view(raw);
                match index(&normal) {
                    Ok(symbols) => {
                        Some((<[u8; 32]>::from(Sha256::digest(normal.as_bytes())), symbols))
                    }
                    Err(err) => {
                        failed = Some(err);
                        None
                    }
                }
            };
            // Невидимые файлы не делают каталог неполным. Проверка DOS-бита
            // производится только здесь (первый инвентарь/дельта), не на вводе.
            let mut eligible = Vec::new();
            if let Some(complete) = changes.inventory {
                self.inventory_complete = complete;
                self.disk.clear();
                self.unknown.clear();
            } else {
                for path in &changes.paths {
                    self.disk.remove(path.as_path());
                    self.unknown.remove(path.as_path());
                }
            }
            if cfg!(windows) {
                for path in &changes.paths {
                    if cancelled() {
                        return Err(gone());
                    }
                    match crate::domain::projects::document_index::skript_disk_visible(root, path) {
                        Ok(true) => eligible.push(path.clone()),
                        Ok(false) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(_) => {
                            if self.unknown.len() < MAX_FILES {
                                self.unknown.insert(Arc::from(path.as_path()));
                            } else {
                                self.inventory_complete = false;
                            }
                        }
                    }
                }
            }
            let eligible = if cfg!(windows) {
                eligible.as_slice()
            } else {
                changes.paths.as_slice()
            };
            let stats = if let Some(complete) = changes.inventory {
                // На полном инвентаре удаляем старые записи скрытых скриптов.
                self.cache
                    .refresh_paths(root, eligible, complete, &mut parse, cancelled)
            } else {
                // Дельта разрешает кэшу удалить запись, если скрипт стал скрытым.
                self.cache
                    .update_paths(root, &changes.paths, &mut parse, cancelled)
            }
            .map_err(io_error)?;
            if let Some(error) = failed {
                return Err(io_error(error));
            }
            let mut retained = Cost::default();
            for entry in self.disk.values() {
                retained.add(entry.cost);
            }
            self.cache
                .visit_loaded(root, eligible, |path, record: Option<Record>| {
                    if cancelled() {
                        return false;
                    }
                    let entry = record.and_then(|(digest, facts)| {
                        let cost = cost(path, &facts)?;
                        if self.disk.len() >= MAX_FILES || !retained.accepts(cost) {
                            return None;
                        }
                        retained.add(cost);
                        Some(Entry {
                            file: WorkspaceFile {
                                symbols: Arc::new(facts),
                                version: HoconDependencyVersion::Disk(digest),
                            },
                            cost,
                        })
                    });
                    if let Some(entry) = entry {
                        self.disk.insert(Arc::from(path), entry);
                    } else if self.unknown.len() < MAX_FILES {
                        self.unknown.insert(Arc::from(path));
                    } else {
                        self.inventory_complete = false;
                    }
                    true
                })
                .map_err(io_error)?;
            if changes.inventory.is_some() && stats.skipped > 0 && self.unknown.is_empty() {
                self.inventory_complete = false;
            }
        }
        let mut unknown = self.unknown.clone();
        let mut visible = self.disk.clone();
        let mut previous = std::mem::take(&mut self.open);
        let mut used = Cost::default();
        for entry in visible.values() {
            used.add(entry.cost);
        }
        let mut entries = batch
            .overlays
            .into_iter()
            .map(|(_, path, pin, text)| (Arc::<Path>::from(path), Some(pin), text))
            .collect::<Vec<_>>();
        if let Some((path, text)) = batch.active_static {
            entries.push((path, None, text));
        }
        for (path, pin, text) in entries {
            if cancelled() {
                return Err(gone());
            }
            if cfg!(windows) && !self.disk.contains_key(&path) {
                // Атрибут живого файла доказан только актуальной записью DOS-
                // видимости из фонового инвентаря. Скрытый/исчезнувший файл,
                // даже открытый и изменённый, не экспортирует свои функции.
                continue;
            }
            // Никакое сохранённое определение не остаётся под непроверенным
            // или слишком большим открытым документом.
            let disk = visible.remove(&path);
            if let Some(old) = disk.as_ref() {
                used.bytes -= old.cost.bytes;
                used.items -= old.cost.items;
            }
            if text.len() > wire::MAX_DOCUMENT_BYTES {
                unknown.insert(path);
                continue;
            }
            let pin = pin.unwrap_or_else(|| {
                HoconDependencyVersion::Disk(Sha256::digest(text.as_bytes()).into())
            });
            let entry = previous
                .remove(&path)
                .filter(|e| e.file.version == pin)
                .or_else(|| {
                    // Открытие неизменённого файла меняет доказательство источника
                    // (disk -> revision), но не требует ещё одного прохода провайдера.
                    let mut e = disk?;
                    if e.file.version != pin
                        && (e.file.version
                            != HoconDependencyVersion::Disk(Sha256::digest(text.as_bytes()).into()))
                    {
                        return None;
                    }
                    e.file.version = pin;
                    Some(e)
                });
            let entry = match entry {
                Some(e) => Some(e),
                None => {
                    let facts = index(text.as_ref()).map_err(io_error)?;
                    cost(&path, &facts).map(|cost| Entry {
                        file: WorkspaceFile {
                            symbols: Arc::new(facts),
                            version: pin,
                        },
                        cost,
                    })
                }
            };
            if let Some(entry) = entry.filter(|e| used.accepts(e.cost)) {
                used.add(entry.cost);
                self.open.insert(path.clone(), entry.clone());
                unknown.remove(&path);
                visible.insert(path, entry);
            } else {
                unknown.insert(path);
            }
        }
        if cancelled() {
            return Err(gone());
        }
        let complete = self.inventory_complete
            && unknown.is_empty()
            && batch.all_overlays
            && visible
                .values()
                .all(|v| v.file.symbols.declarations_complete);
        Ok(WorkspaceSymbols {
            generation: batch.serial,
            complete,
            documents: visible.into_iter().map(|(p, e)| (p, e.file)).collect(),
        })
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::{
        domain::editor_engine::EditorBuffer,
        project_io::{fixtures::Sandbox, language_workspace::DiskChanges},
        workspace::{FileId, TextSource},
    };
    use std::{fs, path::PathBuf};
    fn file(name: &str) -> PathBuf {
        Path::new("plugins/Skript/scripts").join(name)
    }
    fn batch(changes: Option<(Vec<PathBuf>, Option<bool>)>) -> Batch {
        Batch {
            serial: 1,
            changes: changes.map(|(paths, inventory)| DiskChanges { paths, inventory }),
            overlays: vec![],
            active_static: None,
            all_overlays: true,
        }
    }
    fn facts(s: &str) -> wire::DocumentSymbols {
        let name = s.trim().to_owned();
        wire::DocumentSymbols {
            declarations_complete: true,
            complete: true,
            declarations: vec![wire::FunctionDeclaration {
                range: wire::Span {
                    start: 0,
                    end: name.len() as u32,
                },
                name: name.clone(),
                local: false,
                parameters: vec![],
                signature: name,
            }],
            ..Default::default()
        }
    }
    fn first<'a>(w: &'a WorkspaceSymbols, path: &Path) -> &'a str {
        &w.documents[path].symbols.declarations[0].name
    }
    #[test]
    fn unchanged_files_and_idle_overlay_never_reach_provider_again() {
        let area = Sandbox::new();
        let root = &area.0;
        let a = file("a.sk");
        let b = file("b.sk");
        fs::create_dir_all(root.join(a.parent().unwrap())).unwrap();
        fs::write(root.join(&a), "alpha\r\n").unwrap();
        fs::write(root.join(&b), "beta").unwrap();
        let full = || batch(Some((vec![a.clone(), b.clone()], Some(true))));
        let stop = AtomicBool::new(false);
        let mut store = Store::new("signed-A", "2.12");
        let mut parsed = Vec::new();
        let cold = store
            .apply(root, full(), &stop, |s| {
                parsed.push(s.to_owned());
                Ok(facts(s))
            })
            .unwrap();
        assert!(cold.complete);
        parsed.sort();
        assert_eq!(parsed, vec!["alpha\n", "beta"]);
        let mut store = Store::new("signed-A", "2.12");
        let warm = store
            .apply(root, full(), &stop, |_| panic!("warm disk reread"))
            .unwrap();
        assert_eq!(first(&warm, &a), "alpha");
        fs::write(root.join(&a), "replaced").unwrap();
        let delta = store
            .apply(root, batch(Some((vec![a.clone()], None))), &stop, |s| {
                assert_eq!(s, "replaced");
                Ok(facts(s))
            })
            .unwrap();
        assert!(Arc::ptr_eq(
            &warm.documents[&*b].symbols,
            &delta.documents[&*b].symbols
        ));
        let buffer = EditorBuffer::new_read_only("live".into()).unwrap();
        let version = HoconDependencyVersion::Open {
            id: FileId::Live(8),
            generation: 12,
            revision: buffer.revision(),
        };
        let edited = || {
            let mut work = batch(None);
            work.overlays.push((
                FileId::Live(8),
                a.clone(),
                version,
                TextSource::Static("live".into()),
            ));
            work
        };
        let open = store
            .apply(root, edited(), &stop, |s| {
                assert_eq!(s, "live");
                Ok(facts(s))
            })
            .unwrap();
        assert_eq!(first(&open, &a), "live");
        let same = store
            .apply(root, edited(), &stop, |_| panic!("idle overlay reparsed"))
            .unwrap();
        assert_eq!(same.documents[&*a].version, version);
        let closed = store
            .apply(root, batch(None), &stop, |_| {
                panic!("closing overlay read disk")
            })
            .unwrap();
        assert_eq!(first(&closed, &a), "replaced");
        assert_eq!(fs::read_to_string(root.join(&a)).unwrap(), "replaced");
    }

    #[test]
    fn omitted_or_oversized_inputs_do_not_prove_a_global_target() {
        let area = Sandbox::new();
        let root = &area.0;
        let a = file("a.sk");
        let b = file("b.sk");
        fs::create_dir_all(root.join(a.parent().unwrap())).unwrap();
        fs::write(root.join(&a), "alpha").unwrap();
        let mut store = Store::new("signed-B", "other");
        let stop = AtomicBool::new(false);
        let incomplete = store
            .apply(
                root,
                batch(Some((vec![a.clone(), b.clone()], Some(true)))),
                &stop,
                |s| Ok(facts(s)),
            )
            .unwrap();
        assert!(!incomplete.complete);
        assert_eq!(first(&incomplete, &a), "alpha");
        let mut hidden = batch(Some((vec![a.clone()], Some(true))));
        hidden.active_static = Some((
            a.clone().into(),
            TextSource::Static("x".repeat(wire::MAX_DOCUMENT_BYTES + 1).into()),
        ));
        let limited = store
            .apply(root, hidden, &stop, |_| {
                panic!("oversized candidate parsed")
            })
            .unwrap();
        assert!(!limited.complete);
        assert!(limited.documents.is_empty());
    }
    #[test]
    fn incomplete_body_does_not_invalidate_unrelated_complete_declarations() {
        let area = Sandbox::new();
        let root = &area.0;
        let a = file("a.sk");
        fs::create_dir_all(root.join(a.parent().unwrap())).unwrap();
        fs::write(root.join(&a), "alpha").unwrap();
        let mut store = Store::new("signed-A", "2.12");
        let index = store
            .apply(
                root,
                batch(Some((vec![a.clone()], Some(true)))),
                &AtomicBool::new(false),
                |s| {
                    let mut f = facts(s);
                    f.complete = false;
                    Ok(f)
                },
            )
            .unwrap();
        assert!(index.complete);
        assert!(index.documents[&*a].symbols.declarations_complete);
        assert!(!index.documents[&*a].symbols.complete);
    }
}
