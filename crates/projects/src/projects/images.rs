//! Чтение изображений из зарегистрированной серверной папки.

use std::fs::File;
use std::io::Read;

use crate::image_preview::{
    self, ImagePreview, ImagePreviewError, ImagePreviewFormat, MAX_IMAGE_INPUT_BYTES,
};
use crate::project_files::safe_open;

use super::{Project, ProjectError, ProjectFileId};

const PREFIX_BYTES: usize = 64;

impl Project {
    /// Проверяет только небольшой заголовок обычного файла, не декодируя его.
    pub fn probe_image(
        &self,
        id: &ProjectFileId,
    ) -> Result<Option<ImagePreviewFormat>, ImagePreviewError> {
        let mut file = self.open_image_source(id)?;
        let mut prefix = Vec::with_capacity(PREFIX_BYTES);
        file.by_ref()
            .take(PREFIX_BYTES as u64)
            .read_to_end(&mut prefix)?;
        Ok(image_preview::probe(&prefix))
    }

    /// Читает изображение только из зарегистрированного корня; файл не изменяется.
    pub fn read_image(&self, id: &ProjectFileId) -> Result<ImagePreview, ImagePreviewError> {
        let mut file = self.open_image_source(id)?;
        let mut bytes = Vec::with_capacity(PREFIX_BYTES);
        file.by_ref()
            .take(PREFIX_BYTES as u64)
            .read_to_end(&mut bytes)?;
        if image_preview::probe(&bytes).is_none() {
            return Err(ImagePreviewError::UnsupportedFormat);
        }
        let size = file.metadata()?.len();
        if size > MAX_IMAGE_INPUT_BYTES as u64 {
            return Err(ImagePreviewError::InputTooLarge);
        }
        // Заголовок и содержимое читаются из того же fd. Размер мог измениться
        // после metadata: читаем не больше лимита плюс одного контрольного байта.
        let remaining = MAX_IMAGE_INPUT_BYTES + 1 - bytes.len();
        file.take(remaining as u64).read_to_end(&mut bytes)?;
        image_preview::decode(&bytes)
    }

    fn open_image_source(&self, id: &ProjectFileId) -> Result<File, ImagePreviewError> {
        let root = self.root(&id.root_id())?;
        if !safe_open::valid_relative_path(id.relative_path()) {
            return Err(ProjectError::InvalidFilePath.into());
        }
        Ok(safe_open::open_regular_file(
            root.path(),
            id.relative_path(),
        )?)
    }
}

#[cfg(test)]
mod tests;
