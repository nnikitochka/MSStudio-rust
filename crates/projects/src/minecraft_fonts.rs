//! Версионные шрифты Minecraft для предпросмотра, не тема редактора.
use std::{collections::BTreeMap, fmt, sync::Arc};

mod legacy;
pub mod render;
mod repository;
mod resources;

pub use legacy::LegacyPages;
pub(crate) use repository::{CACHE_ENTRY_LIMIT, CACHE_LOCK, CACHE_TOTAL_LIMIT, owned_cache_name};
pub use repository::{FontCacheStatus, FontRepository};

pub use crate::minecraft_resources::{DownloadProgress, DownloadStage};

#[derive(Clone, Debug)]
pub struct FontBundle {
    pub version: String,
    /// Порядок провайдеров оригинального default font после разрешения ссылок.
    pub providers: Vec<FontProvider>,
    /// Некоторые провайдеры не поддерживаются; недостающие глифы рисует IDE.
    pub partial: bool,
    /// В прежнем кэше нет Unicode-страниц; доступна явная дозагрузка.
    pub needs_legacy_upgrade: bool,
    /// Индекс замен нужен лишь для видимой обфускации. Впервые вычисляется
    /// в том же worker, что готовит предпросмотр; разделяется обеими панелями.
    pub obfuscation: std::sync::OnceLock<render::LoadedObfuscation>,
}

#[derive(Clone, Debug)]
pub enum FontProvider {
    Space {
        advances: BTreeMap<char, f32>,
    },
    Bitmap {
        png: Arc<[u8]>,
        height: u16,
        ascent: i16,
        chars: Vec<String>,
    },
    LegacyUnicode {
        sizes: Arc<[u8]>,
        pages: LegacyPages,
        /// Старый FontRenderer смещает жирный глиф на целый игровой пиксель.
        classic: bool,
    },
    Unihex {
        zip: Arc<[u8]>,
        size_overrides: Vec<GlyphSizeOverride>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GlyphSizeOverride {
    pub from: char,
    pub to: char,
    pub left: u8,
    pub right: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FontError {
    InvalidVersion,
    VersionNotFound,
    Unsupported,
    Network,
    Integrity,
    Format,
    Limit,
    Storage,
    Cancelled,
}

impl fmt::Display for FontError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidVersion => "Недопустимый идентификатор версии Minecraft",
            Self::VersionNotFound => "Версия не найдена в каталоге Mojang",
            Self::Unsupported => "Провайдеры шрифта этой версии не поддерживаются",
            Self::Network => "Не удалось получить данные с серверов Mojang",
            Self::Integrity => "Размер или контрольная сумма ресурса Mojang не совпали",
            Self::Format => "Некорректный формат ресурсов шрифта",
            Self::Limit => "Превышен лимит ресурсов шрифта или хранилища",
            Self::Storage => "Хранилище шрифтов недоступно или занято",
            Self::Cancelled => "Загрузка шрифта отменена",
        })
    }
}

impl std::error::Error for FontError {}

impl From<crate::minecraft_resources::ResourceError> for FontError {
    fn from(error: crate::minecraft_resources::ResourceError) -> Self {
        use crate::minecraft_resources::ResourceError;
        match error {
            ResourceError::InvalidVersion => Self::InvalidVersion,
            ResourceError::VersionNotFound => Self::VersionNotFound,
            ResourceError::Unsupported => Self::Unsupported,
            ResourceError::Network | ResourceError::Dns | ResourceError::Timeout => Self::Network,
            ResourceError::Integrity => Self::Integrity,
            ResourceError::Format => Self::Format,
            ResourceError::Limit => Self::Limit,
            ResourceError::Storage => Self::Storage,
            ResourceError::Cancelled => Self::Cancelled,
        }
    }
}
