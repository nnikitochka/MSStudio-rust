//! Чтение ограниченного NBT-снимка из зарегистрированной серверной сборки.
use std::{fs::File, io::Read};

use super::{Project, ProjectError, ProjectFileId, artifact_stamp::FileStamp};
use crate::{
    nbt::{self, NbtDocument, NbtError},
    project_files::safe_open,
};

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

    /// Снимок, привязанный к исходному обычному файлу и его физическому
    /// штампу. Положительное распознавание требует полной проверки дерева.
    pub fn read_nbt(
        &self,
        id: &ProjectFileId,
    ) -> Result<Result<NbtDocument, NbtError>, ProjectError> {
        let mut file = self.open_nbt_source(id)?;
        let stamp = FileStamp::for_file(&file)?;
        if stamp.len() > nbt::MAX_INPUT_BYTES as u64 {
            return Ok(Err(NbtError::InputLimit));
        }
        let mut bytes = Vec::with_capacity(stamp.len() as usize + 1);
        file.by_ref()
            .take(nbt::MAX_INPUT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        let result = nbt::decode(bytes);
        if FileStamp::for_file(&file)? != stamp
            || FileStamp::for_file(&self.open_nbt_source(id)?)? != stamp
        {
            return Ok(Err(NbtError::Changed));
        }
        Ok(result)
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
