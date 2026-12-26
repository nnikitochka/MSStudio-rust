//! Вкладки изображений не принадлежат редактору текста или журналу автосохранения.
use std::sync::Arc;

use msstudio::image_preview::{ImagePreview, ImagePreviewError, ImagePreviewFormat};

use super::{FileId, FileKind, LoadedDocument, Workspace};

pub(crate) enum LoadedFile {
    // Полный снимок текста (включая независимые визуальные метаданные)
    // передаётся по IO-очереди так же, как при восстановлении сессии.
    Text(Box<LoadedDocument>),
    Image(ImagePreview),
    Nbt(super::NbtState),
    LargeText(
        Arc<msstudio::projects::LargeText>,
        Option<msstudio::projects::LargeTextPage>,
    ),
}

pub(crate) enum RestoredFile {
    Text(Box<LoadedDocument>),
    Image(ImagePreviewFormat),
    Nbt(super::NbtState),
    LargeText(Arc<msstudio::projects::LargeText>),
    DeferredRecovery,
}

pub(crate) enum ImageState {
    Pending,
    Loading,
    Ready(Arc<ImagePreview>),
    Failed(ImagePreviewError),
}

pub(crate) fn format_name(format: ImagePreviewFormat) -> &'static str {
    match format {
        ImagePreviewFormat::Png => "PNG",
        ImagePreviewFormat::Jpeg => "JPEG",
        ImagePreviewFormat::Gif => "GIF",
        ImagePreviewFormat::Bmp => "BMP",
        ImagePreviewFormat::WebP => "WebP",
    }
}

impl Workspace {
    pub(crate) fn accept_loaded_file(&mut self, file: FileId, loaded: LoadedFile) -> bool {
        match loaded {
            LoadedFile::Text(document) => self.insert_loaded(file, *document),
            LoadedFile::Image(image) => self.insert_image(file, image),
            LoadedFile::Nbt(state) => self.insert_nbt(file, state),
            LoadedFile::LargeText(handle, page) => self.insert_large_text(file, handle, page),
        }
    }

    pub(crate) fn image_tab(&self, file: FileId) -> Option<&ImageState> {
        self.images.get(&file)
    }

    pub(crate) fn insert_image_marker(&mut self, file: FileId, format: ImagePreviewFormat) -> bool {
        if !self.can_open_tab(file) || !self.can_refresh_from_disk(file) {
            return false;
        }
        // Изменённый внешним приложением чистый текстовый файл мог стать картинкой.
        self.previews.remove(&file);
        self.nbts.remove(&file);
        self.large_texts.remove(&file);
        self.forget_edit(file);
        self.forget_cached_file(file);
        self.carets.remove(&file);
        self.editor_scroll.remove(&file);
        self.restore_editor_scroll.remove(&file);
        let meta = self.files.get_mut(&file).expect("registered file");
        meta.kind = FileKind::Image;
        meta.language = format_name(format);
        self.images.insert(file, ImageState::Pending);
        self.open(file);
        true
    }

    pub(crate) fn insert_image(&mut self, file: FileId, image: ImagePreview) -> bool {
        if !self.insert_image_marker(file, image.format) {
            return false;
        }
        *self.images.get_mut(&file).expect("opened image") = ImageState::Ready(Arc::new(image));
        true
    }

    pub(crate) fn begin_image_load(&mut self, file: FileId) -> bool {
        let Some(tab) = self.images.get_mut(&file) else {
            return false;
        };
        if self.active_file != Some(file) || !matches!(tab, ImageState::Pending) {
            return false;
        }
        *tab = ImageState::Loading;
        true
    }

    pub(crate) fn image_loading(&self, file: FileId) -> bool {
        self.active_file == Some(file)
            && self
                .images
                .get(&file)
                .is_some_and(|tab| matches!(tab, ImageState::Loading))
    }

    pub(crate) fn fail_image_load(&mut self, file: FileId, error: ImagePreviewError) {
        if self.image_loading(file) {
            *self.images.get_mut(&file).expect("loading image") = ImageState::Failed(error);
        }
    }

    pub(super) fn release_active_image(&mut self) {
        // Вкладка хранит тип и идентификатор, но не декодированные пиксели,
        // когда пользователь перешёл к другому файлу.
        if let Some(tab) = self.active_file.and_then(|id| self.images.get_mut(&id)) {
            *tab = ImageState::Pending;
        }
    }
}
