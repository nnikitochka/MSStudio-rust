//! Производный глобальный кэш: только по явному открытию доски, без чтения JAR.
use super::{
    DependencyGraph, GraphProjection, GraphSignature, layout::BoardLayout,
    projection::projected_edges,
};
use crate::{local_metadata, project_files::safe_open};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    path::Path,
};

const FILE: &str = "plugin-graph.json";
const LOCK: &str = "plugin-graph.lock";
const VERSION: u32 = 2;
const MAX_RECORDS: usize = 8;
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
struct Header {
    version: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cache {
    version: u32,
    records: Vec<Record>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    signature: GraphSignature,
    graph: DependencyGraph,
    layout: BoardLayout,
    checksum: GraphSignature,
}

#[derive(Serialize)]
struct Payload<'a> {
    signature: GraphSignature,
    graph: &'a DependencyGraph,
    layout: &'a BoardLayout,
}

#[derive(Serialize)]
struct RecordRef<'a> {
    #[serde(flatten)]
    payload: Payload<'a>,
    checksum: GraphSignature,
}

#[derive(Serialize)]
struct CacheRef<'a> {
    version: u32,
    records: Vec<RecordRef<'a>>,
}

struct HashWriter(Sha256);
impl Write for HashWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.update(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Payload<'_> {
    fn checksum(&self) -> Option<GraphSignature> {
        let mut writer = HashWriter(Sha256::new());
        serde_json::to_writer(&mut writer, self).ok()?;
        Some(GraphSignature(writer.0.finalize().into()))
    }
}

impl Record {
    fn payload(&self) -> Payload<'_> {
        Payload {
            signature: self.signature,
            graph: &self.graph,
            layout: &self.layout,
        }
    }
    fn valid(&self) -> bool {
        self.graph.valid() && self.payload().checksum() == Some(self.checksum)
    }
}

fn safe_path(path: &Path, directory: bool, absent_ok: bool) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) if !safe_open::is_indirect(&meta) => {
            if directory {
                meta.is_dir()
            } else {
                if !meta.is_file() {
                    return false;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if meta.nlink() != 1 {
                        return false;
                    }
                }
                true
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => absent_ok,
        _ => false,
    }
}

fn safe_storage(storage: &Path) -> bool {
    safe_path(storage, true, false)
        && safe_path(&storage.join(FILE), false, true)
        && safe_path(&storage.join(LOCK), false, true)
}

fn read(storage: &Path) -> io::Result<Vec<Record>> {
    let Some(bytes) = local_metadata::read_bytes(storage, FILE, MAX_BYTES as u64)? else {
        return Ok(Vec::new());
    };
    if serde_json::from_slice::<Header>(&bytes).is_ok_and(|header| header.version > VERSION) {
        // Не перезаписываем неизвестный формат более новой программы.
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let Ok(cache) = serde_json::from_slice::<Cache>(&bytes) else {
        return Ok(Vec::new());
    };
    if cache.version != VERSION || cache.records.len() > MAX_RECORDS {
        return Ok(Vec::new());
    }
    let mut keys = HashSet::with_capacity(cache.records.len());
    if !cache
        .records
        .iter()
        .all(|record| keys.insert(record.signature))
    {
        return Ok(Vec::new());
    }
    Ok(cache.records)
}

/// Геометрия дисковой записи относится только к видимой проекции.
/// Индексы восстанавливаются из проверенного исходного графа, а не доверяются кэшу.
fn validated_indices(
    graph: &DependencyGraph,
    layout: &BoardLayout,
    cancelled: &impl Fn() -> bool,
) -> Option<(Vec<usize>, Vec<usize>)> {
    let (nodes, relations) = graph.installed_indices(cancelled).ok()?;
    let edges = projected_edges(graph, &nodes, &relations);
    if cancelled() || !layout.validate(nodes.len(), &edges) || cancelled() {
        return None;
    }
    Some((nodes, relations))
}

pub(super) fn load<F: Fn() -> bool>(
    storage: &Path,
    signature: GraphSignature,
    cancelled: F,
) -> Option<(DependencyGraph, GraphProjection)> {
    if cancelled() || !safe_storage(storage) {
        return None;
    }
    let _lock = local_metadata::try_cache_lock(storage, LOCK, false).ok()??;
    let record = read(storage)
        .ok()?
        .into_iter()
        .find(|r| r.signature == signature)?;
    if cancelled() || !record.valid() {
        return None;
    }
    let (nodes, relations) = validated_indices(&record.graph, &record.layout, &cancelled)?;
    Some((
        record.graph,
        GraphProjection {
            nodes,
            relations,
            layout: Ok(record.layout),
        },
    ))
}

pub(super) fn store<F: Fn() -> bool>(
    storage: &Path,
    signature: GraphSignature,
    graph: &DependencyGraph,
    overview: &GraphProjection,
    cancelled: F,
) {
    let Ok(layout) = &overview.layout else { return };
    if cancelled() || !safe_storage(storage) || !graph.valid() {
        return;
    }
    let Some((nodes, relations)) = validated_indices(graph, layout, &cancelled) else {
        return;
    };
    if nodes != overview.nodes || relations != overview.relations {
        return;
    }
    let Ok(Some(_lock)) = local_metadata::try_cache_lock(storage, LOCK, true) else {
        return;
    };
    if !safe_storage(storage) {
        return;
    }
    let Ok(mut records) = read(storage) else {
        return;
    };
    if cancelled() {
        return;
    }
    // Повторная проверка под эксклюзивной блокировкой: другой экземпляр
    // мог закончить ту же доску, пока мы считали маршруты.
    if records.iter().any(|r| {
        r.signature == signature
            && r.valid()
            && validated_indices(&r.graph, &r.layout, &cancelled).is_some()
    }) {
        return;
    }
    records.retain(|record| record.signature != signature && record.valid());
    let payload = Payload {
        signature,
        graph,
        layout,
    };
    let Some(checksum) = payload.checksum() else {
        return;
    };
    let mut refs: Vec<_> = records
        .iter()
        .rev()
        .take(MAX_RECORDS - 1)
        .rev()
        .map(|record| RecordRef {
            payload: record.payload(),
            checksum: record.checksum,
        })
        .collect();
    refs.push(RecordRef { payload, checksum });
    let mut cache = CacheRef {
        version: VERSION,
        records: refs,
    };
    loop {
        if cancelled() {
            return;
        }
        match local_metadata::encode_json(&cache, MAX_BYTES) {
            Ok(bytes) => {
                if !cancelled() && safe_storage(storage) {
                    let _ = local_metadata::atomic_write(storage, FILE, &bytes);
                }
                return;
            }
            Err(error)
                if error.kind() == io::ErrorKind::FileTooLarge && cache.records.len() > 1 =>
            {
                cache.records.remove(0);
            }
            _ => return,
        }
    }
}
