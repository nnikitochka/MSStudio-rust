//! Чтение и сохранение ограниченного NBT-снимка зарегистрированной сборки.
use std::{fmt, fs::File, io::Read, sync::Arc};

use sha2::{Digest, Sha256};

use super::{
    Project, ProjectError, ProjectFileId, ProjectId, RootBinding, artifact_stamp::FileStamp,
};
use crate::{
    nbt::{self, NbtDocument, NbtError, PreparedNbt},
    project_files::safe_open,
};

/// Подтверждённое чтение с логическим адресом и физической ревизией.
/// Сырые байты сжатого файла не удерживаются в памяти.
#[derive(Clone)]
pub struct NbtSnapshot {
    project: ProjectId,
    source: ProjectFileId,
    binding: RootBinding,
    stamp: FileStamp,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    digest: [u8; 32],
    document: Arc<NbtDocument>,
}

impl NbtSnapshot {
    pub fn project(&self) -> ProjectId {
        self.project
    }

    pub fn source(&self) -> &ProjectFileId {
        &self.source
    }

    pub fn binding(&self) -> &RootBinding {
        &self.binding
    }

    pub fn document(&self) -> &Arc<NbtDocument> {
        &self.document
    }
}

impl fmt::Debug for NbtSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NbtSnapshot")
            .field("project", &self.project)
            .field("compression", &self.document.compression())
            .field("nodes", &self.document.node_count())
            .field("input_bytes", &self.stamp.len())
            .finish_non_exhaustive()
    }
}

struct ReadNbt {
    stamp: FileStamp,
    digest: [u8; 32],
    document: NbtDocument,
}

impl Project {
    /// Суффикс .dat сам по себе не доказывает формат: проверяем короткий
    /// префикс лишь у явно открываемого файла, не при обходе мира.
    pub fn probe_nbt(&self, id: &ProjectFileId) -> Result<bool, ProjectError> {
        if !nbt::candidate_path(id.relative_path()) {
            return Ok(false);
        }
        if nbt::explicit_path(id.relative_path()) {
            return Ok(true);
        }
        let file = self.open_nbt_source(id)?;
        let mut prefix = Vec::with_capacity(2);
        file.take(2).read_to_end(&mut prefix)?;
        Ok(nbt::probe(&prefix).is_some())
    }

    /// Совместимый просмотр без удержания ревизии для записи.
    pub fn read_nbt(
        &self,
        id: &ProjectFileId,
    ) -> Result<Result<NbtDocument, NbtError>, ProjectError> {
        Ok(self.read_nbt_file(id)?.map(|read| read.document))
    }

    /// Снимок для редактора: положительное распознавание требует полной
    /// проверки дерева и неизменившегося физического штампа.
    pub fn open_nbt(
        &self,
        id: &ProjectFileId,
    ) -> Result<Result<NbtSnapshot, NbtError>, ProjectError> {
        let binding = self.root(&id.root_id())?.binding();
        Ok(self.read_nbt_file(id)?.map(|read| NbtSnapshot {
            project: self.id(),
            source: id.clone(),
            binding,
            stamp: read.stamp,
            digest: read.digest,
            document: Arc::new(read.document),
        }))
    }

    fn read_nbt_file(&self, id: &ProjectFileId) -> Result<Result<ReadNbt, NbtError>, ProjectError> {
        let mut file = self.open_nbt_source(id)?;
        let stamp = FileStamp::for_file(&file)?;
        if stamp.len() > nbt::MAX_INPUT_BYTES as u64 {
            return Ok(Err(NbtError::InputLimit));
        }
        let mut bytes = Vec::with_capacity(stamp.len() as usize + 1);
        file.by_ref()
            .take(nbt::MAX_INPUT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != stamp.len() {
            return Ok(Err(NbtError::Changed));
        }
        let digest = Sha256::digest(&bytes).into();
        let result = nbt::decode(bytes);
        if FileStamp::for_file(&file)? != stamp
            || FileStamp::for_file(&self.open_nbt_source(id)?)? != stamp
        {
            return Ok(Err(NbtError::Changed));
        }
        Ok(result.map(|document| ReadNbt {
            stamp,
            digest,
            document,
        }))
    }

    /// Вызывать только в файловом worker с актуальным Project из репозитория.
    /// Подготовленный документ должен происходить именно из этого снимка.
    pub fn save_nbt(
        &self,
        snapshot: &NbtSnapshot,
        prepared: PreparedNbt,
    ) -> Result<NbtSnapshot, ProjectError> {
        if self.id() != snapshot.project {
            return Err(ProjectError::RootBindingChanged);
        }
        self.check_binding(&snapshot.binding)?;
        if snapshot.source.root_id() != snapshot.binding.id()
            || !Arc::ptr_eq(prepared.baseline(), snapshot.document())
        {
            return Err(ProjectError::SaveConflict);
        }
        let root = self.edit_root(&snapshot.source)?;
        #[cfg(target_os = "linux")]
        {
            let bytes = prepared.bytes();
            if bytes.is_some_and(|bytes| bytes.len() > nbt::MAX_INPUT_BYTES) {
                return Err(ProjectError::FileTooLarge);
            }
            let digest: [u8; 32] =
                bytes.map_or(snapshot.digest, |bytes| Sha256::digest(bytes).into());
            let stamp = super::edit::linux::replace_nbt(
                root,
                snapshot.source.relative_path(),
                &snapshot.stamp,
                &snapshot.digest,
                bytes,
                &digest,
            )?;
            Ok(NbtSnapshot {
                project: snapshot.project,
                source: snapshot.source.clone(),
                binding: snapshot.binding.clone(),
                stamp,
                digest,
                document: prepared.into_document(),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (root, prepared);
            Err(ProjectError::SaveUnsupported)
        }
    }

    fn open_nbt_source(&self, id: &ProjectFileId) -> Result<File, ProjectError> {
        let root = self.root(&id.root_id())?;
        if !safe_open::valid_relative_path(id.relative_path()) {
            return Err(ProjectError::InvalidFilePath);
        }
        Ok(safe_open::open_regular_file(
            root.path(),
            id.relative_path(),
        )?)
    }
}

#[cfg(test)]
mod tests;
