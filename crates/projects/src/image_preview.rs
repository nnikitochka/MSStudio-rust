//! Project-aware adapter for the in-memory image decoder.
use crate::projects::ProjectError;
use msstudio_codecs::image_preview::ImagePreviewError as DecodeError;
pub use msstudio_codecs::image_preview::{ImagePreview, ImagePreviewFormat, is_image_path};
pub(crate) use msstudio_codecs::image_preview::{MAX_IMAGE_INPUT_BYTES, probe};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImagePreviewError {
    Project(ProjectError),
    UnsupportedFormat,
    InputTooLarge,
    DimensionsTooLarge,
    DecodeFailed,
}

impl From<ProjectError> for ImagePreviewError {
    fn from(error: ProjectError) -> Self {
        Self::Project(error)
    }
}

impl From<std::io::Error> for ImagePreviewError {
    fn from(error: std::io::Error) -> Self {
        Self::Project(error.into())
    }
}

impl From<DecodeError> for ImagePreviewError {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::UnsupportedFormat => Self::UnsupportedFormat,
            DecodeError::InputTooLarge => Self::InputTooLarge,
            DecodeError::DimensionsTooLarge => Self::DimensionsTooLarge,
            DecodeError::DecodeFailed => Self::DecodeFailed,
        }
    }
}

pub fn decode(bytes: &[u8]) -> Result<ImagePreview, ImagePreviewError> {
    msstudio_codecs::image_preview::decode(bytes).map_err(Into::into)
}
