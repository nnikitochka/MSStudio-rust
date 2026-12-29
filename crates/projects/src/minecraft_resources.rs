//! Общий проверяемый источник версионных ресурсов Mojang.
pub(crate) mod manifest;
pub(crate) mod policy;

/// Этап получения ресурса Minecraft, отражающий фактическую операцию загрузчика.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadStage {
    Cache,
    Manifest,
    Version,
    AssetIndex,
    Client,
    Resources,
    Save,
}

impl DownloadStage {
    pub const ALL: [Self; 7] = [
        Self::Cache,
        Self::Manifest,
        Self::Version,
        Self::AssetIndex,
        Self::Client,
        Self::Resources,
        Self::Save,
    ];
}

/// Число байтов текущего HTTP-ответа; неизвестный размер не заменяется оценкой.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DownloadProgress {
    pub stage: DownloadStage,
    pub bytes: u64,
    pub total: Option<u64>,
}

impl DownloadProgress {
    pub const fn stage(stage: DownloadStage) -> Self {
        Self {
            stage,
            bytes: 0,
            total: None,
        }
    }
}

/// Ошибки общего проверяемого источника ресурсов Minecraft.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceError {
    InvalidVersion,
    VersionNotFound,
    Unsupported,
    Network,
    Dns,
    Timeout,
    Integrity,
    Format,
    Limit,
    Storage,
    Cancelled,
}

impl std::fmt::Display for ResourceError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::InvalidVersion => "Недопустимый идентификатор версии Minecraft",
            Self::VersionNotFound => "Версия не найдена в каталоге Mojang",
            Self::Unsupported => "Ресурс этой версии не поддерживается",
            Self::Network => "Не удалось получить данные с серверов Mojang",
            Self::Dns => "Не удалось разрешить адрес серверов Mojang (DNS)",
            Self::Timeout => "Время ожидания ответа серверов Mojang истекло",
            Self::Integrity => "Размер или контрольная сумма ресурса Mojang не совпали",
            Self::Format => "Некорректный формат ресурсов Minecraft",
            Self::Limit => "Превышен лимит ресурсов Minecraft или хранилища",
            Self::Storage => "Хранилище ресурсов недоступно или занято",
            Self::Cancelled => "Получение ресурса отменено",
        })
    }
}

impl std::error::Error for ResourceError {}
