//! Контекстная подсказка конфигураций. Запрос привязан к документу, ревизии и корню.
use std::{
    borrow::Cow,
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

use msstudio_extensions::{
    CatalogSource, CatalogValueFilter, Manifest, Registry, ScalarSuggestion, ValueSuggestions,
    catalog_string_literal,
};
use msstudio_projects::resource_browser::{SoundCatalog, SoundRepository};

use super::{EditorBatch, EditorInput, Presentation};
use crate::{
    domain::{
        editor_engine::Revision,
        hocon, json,
        project_files::FileKind,
        projects::{
            BuildArtifacts, CatalogKind, CoreDetection, MaterialCatalog, MaterialError, PluginJar,
            ProjectId, ProjectRepository, RootBinding,
        },
        properties, toml, yaml,
    },
    localization::Key,
    workspace::{FileId, HoconOverlays, TextSource},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletionTarget {
    pub id: FileId,
    pub epoch: u64,
    pub generation: u64,
    pub revision: Revision,
    pub caret: usize,
    project: ProjectId,
    binding: RootBinding,
    catalog_pin: Option<CatalogPin>,
    hocon_generation: Option<u64>,
    language_provider: bool,
    language_generation: Option<u64>,
}

/// Доказательство конкретного опубликованного снимка, а не только версии
/// Minecraft/пути. Сравнение O(1), старый snapshot удерживается до закрытия lookup.
#[derive(Clone)]
pub struct CatalogPin(Arc<BuildArtifacts>);

impl std::fmt::Debug for CatalogPin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("CatalogPin")
    }
}

impl PartialEq for CatalogPin {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for CatalogPin {}

pub struct CompletionRequest {
    pub target: CompletionTarget,
    provider: Option<CompletionProvider<'static>>,
    file_kind: FileKind,
    text: TextSource,
    catalog_pin: Option<CatalogPin>,
    sound_catalog: Option<SoundCatalog>,
    sound_pending: bool,
    hocon: Option<HoconRequest>,
    language: Option<(
        &'static crate::extensions::languages::Provider,
        crate::workspace::PreviewText,
    )>,
}

/// Реестр неизменен в пределах запуска, поэтому запрос хранит ссылку на
/// уже выбранный контракт, а не заново ищет его по пути в IO-потоке.
#[derive(Clone, Copy)]
enum CompletionProvider<'a> {
    Extension(&'a Manifest),
    MaterialValue,
}

fn plugin_folder(relative: &Path) -> Option<&str> {
    let mut parts = relative.components();
    let (Component::Normal(directory), Component::Normal(folder)) = (parts.next()?, parts.next()?)
    else {
        return None;
    };
    let folder = folder.to_str()?;
    (directory == "plugins"
        && !folder.eq_ignore_ascii_case(".paper-remapped")
        && matches!(parts.next(), Some(Component::Normal(_)))
        && parts.all(|part| matches!(part, Component::Normal(_))))
    .then_some(folder)
}

fn same_plugin_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || (!a.is_ascii() || !b.is_ascii()) && a.to_lowercase() == b.to_lowercase()
}

fn completion_provider<'a>(
    registry: &'a Registry,
    relative: &Path,
    plugins: Option<&[PluginJar]>,
) -> Option<CompletionProvider<'a>> {
    if let Some(manifest) = registry.matching(relative) {
        return Some(CompletionProvider::Extension(manifest));
    }
    let folder = plugin_folder(relative)?;
    // Позитивное совпадение по существующей семантике панели Plugins:
    // имя или ID из дескриптора, а не имя файла JAR.
    let mut owners = plugins?.iter().filter(|jar| {
        jar.manifests.iter().any(|manifest| {
            same_plugin_name(&manifest.name, folder)
                || manifest
                    .id
                    .as_deref()
                    .is_some_and(|id| same_plugin_name(id, folder))
        })
    });
    let owner = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    let mut matched = owner.manifests.iter().filter(|manifest| {
        same_plugin_name(&manifest.name, folder)
            || manifest
                .id
                .as_deref()
                .is_some_and(|id| same_plugin_name(id, folder))
    });
    let owner_name = &matched.next()?.name;
    if matched.any(|manifest| !same_plugin_name(&manifest.name, owner_name)) {
        return None;
    }
    let extension_installed = registry.manifests().iter().any(|extension| {
        let [directory, extension_folder, _, ..] = extension.file_components() else {
            return false;
        };
        directory.eq_ignore_ascii_case("plugins")
            && (same_plugin_name(folder, extension_folder)
                || owner
                    .manifests
                    .iter()
                    .filter(|manifest| same_plugin_name(&manifest.name, owner_name))
                    .any(|manifest| {
                        same_plugin_name(&manifest.name, extension_folder)
                            || manifest
                                .id
                                .as_deref()
                                .is_some_and(|id| same_plugin_name(id, extension_folder))
                    }))
    });
    (!extension_installed).then_some(CompletionProvider::MaterialValue)
}

/// Общая модель предложения с источником данных, а не новый lookup UI.
enum CompletionSource<'a> {
    Materials {
        default_lowercase: bool,
    },
    StaticValues(Vec<&'a ScalarSuggestion>),
    DeclaredKeys(Vec<&'a str>),
    Catalog {
        source: CatalogSource,
        default_lowercase: bool,
        filter: Option<CatalogValueFilter<'a>>,
    },
}

struct CompletionPlan<'a> {
    range: Range<usize>,
    prefix: String,
    needs_colon: bool,
    needs_quotes: bool,
    source: CompletionSource<'a>,
}

impl<'a> CompletionProvider<'a> {
    fn uses_catalog(self) -> bool {
        match self {
            Self::Extension(manifest) => manifest.has_catalog_sources(),
            Self::MaterialValue => true,
        }
    }

    fn uses_minecraft_sounds(self) -> bool {
        matches!(self, Self::Extension(manifest) if manifest.has_catalog_source(CatalogSource::MinecraftSounds))
    }

    fn plan(self, text: &str, caret: usize) -> Option<CompletionPlan<'a>> {
        match self {
            Self::Extension(manifest) => {
                if manifest.has_value_completions()
                    && let Some(context) = yaml::value_completion_context(text, caret)
                {
                    let source = match manifest.value_completion(&context.path)? {
                        ValueSuggestions::Static(values) if !values.is_empty() => {
                            CompletionSource::StaticValues(values)
                        }
                        ValueSuggestions::Static(_) => return None,
                        ValueSuggestions::Catalog {
                            source,
                            lowercase,
                            filter,
                        } => CompletionSource::Catalog {
                            source,
                            default_lowercase: lowercase,
                            filter: Some(filter),
                        },
                    };
                    return Some(CompletionPlan {
                        range: context.range,
                        prefix: context.prefix,
                        needs_colon: false,
                        needs_quotes: false,
                        source,
                    });
                }
                let context = yaml::key_completion_context(text, caret)?;
                let source = if let Some(rule) = manifest.key_completion(&context.mapping_path) {
                    if !context.catalog_eligible {
                        return None;
                    }
                    match rule.source() {
                        CatalogSource::BukkitMaterials => CompletionSource::Materials {
                            default_lowercase: rule.lowercase(),
                        },
                        source => CompletionSource::Catalog {
                            source,
                            default_lowercase: false,
                            filter: None,
                        },
                    }
                } else {
                    let keys: Vec<_> = manifest
                        .declared_keys(&context.mapping_path)
                        .filter(|name| !context.present_keys.contains(*name))
                        .collect();
                    if keys.is_empty() {
                        return None;
                    }
                    CompletionSource::DeclaredKeys(keys)
                };
                let range =
                    if context.quoted && !matches!(source, CompletionSource::Materials { .. }) {
                        (context.range.start - 1)..(context.range.end + 1)
                    } else {
                        context.range
                    };
                Some(CompletionPlan {
                    range,
                    prefix: context.prefix,
                    needs_colon: context.needs_colon,
                    needs_quotes: false,
                    source,
                })
            }
            Self::MaterialValue => material_plan(FileKind::Yaml, text, caret),
        }
    }
}

fn material_plan(kind: FileKind, text: &str, caret: usize) -> Option<CompletionPlan<'static>> {
    let context = match kind {
        FileKind::Yaml => {
            let context = yaml::material_value_context(text, caret)?;
            msstudio_languages::MaterialValueContext {
                range: context.range,
                prefix: context.prefix,
                needs_quotes: false,
            }
        }
        FileKind::Hocon => hocon::material_value_context(text, caret)?,
        FileKind::Json => json::material_value_context(text, caret)?,
        FileKind::Toml => toml::material_value_context(text, caret)?,
        FileKind::Properties => properties::material_value_context(text, caret)?,
        _ => return None,
    };
    Some(CompletionPlan {
        range: context.range,
        prefix: context.prefix,
        needs_colon: false,
        needs_quotes: context.needs_quotes,
        source: CompletionSource::Materials {
            default_lowercase: false,
        },
    })
}

/// Регистр зависит от источника, а не от редактора или механизма lookup.
#[derive(Clone, Copy, Debug, Default)]
pub enum CompletionCase {
    #[default]
    Preserve,
    FollowLastAsciiLetter {
        default_lowercase: bool,
    },
}

pub struct CompletionCandidate {
    /// Каноническое имя, не меняется при уточнении префикса.
    pub name: String,
    /// Собственная необязательная подпись справа; None не требует аллокации.
    pub right_text: Option<Box<str>>,
    insertion: CandidateInsertion,
}

/// Способ записи и способ сравнения не смешиваются с регистром.
enum CandidateInsertion {
    LegacyMaterial,
    QuotedMaterial,
    Literal(Box<str>),
    DeclaredKey,
    HoconPath {
        quoted: bool,
    },
    LanguageProvider(Box<str>),
    Catalog {
        source: CatalogSource,
        value: bool,
        uppercase: bool,
        lowercase: bool,
    },
}

#[cfg(feature = "test-support")]
impl CompletionCandidate {
    pub fn sound_catalog_fixture(name: &str, value: bool) -> Self {
        assert!(msstudio_extensions::canonical_resource_id(name));
        Self {
            name: name.to_owned(),
            right_text: None,
            insertion: CandidateInsertion::Catalog {
                source: CatalogSource::MinecraftSounds,
                value,
                uppercase: true,
                lowercase: true,
            },
        }
    }
}

impl From<String> for CompletionCandidate {
    fn from(name: String) -> Self {
        Self {
            name,
            right_text: None,
            insertion: CandidateInsertion::LegacyMaterial,
        }
    }
}

impl From<&str> for CompletionCandidate {
    fn from(name: &str) -> Self {
        Self::from(name.to_owned())
    }
}

impl From<&ScalarSuggestion> for CompletionCandidate {
    fn from(value: &ScalarSuggestion) -> Self {
        let literal = value.yaml_literal();
        let mut name = value.display();
        if name.is_empty() {
            name = literal.clone();
        }
        Self {
            name,
            right_text: None,
            insertion: CandidateInsertion::Literal(literal.into_boxed_str()),
        }
    }
}

pub struct CompletionItems {
    pub range: Range<usize>,
    pub needs_colon: bool,
    pub candidates: Vec<CompletionCandidate>,
    pub prefix: String,
    pub case: CompletionCase,
}

pub enum CompletionOutcome {
    NoContext,
    Unavailable(Key),
    Ready(CompletionItems),
    Catalog {
        pin: CatalogPin,
        result: Result<CompletionItems, Key>,
    },
}

impl From<msstudio_extensions::language::Completion> for CompletionItems {
    fn from(data: msstudio_extensions::language::Completion) -> Self {
        Self {
            range: data.range.bytes(),
            needs_colon: false,
            candidates: data
                .candidates
                .into_iter()
                .map(|candidate| CompletionCandidate {
                    name: candidate.label,
                    right_text: (!candidate.detail.is_empty())
                        .then(|| candidate.detail.into_boxed_str()),
                    insertion: CandidateInsertion::LanguageProvider(
                        candidate.insert.into_boxed_str(),
                    ),
                })
                .collect(),
            prefix: data.prefix,
            case: CompletionCase::Preserve,
        }
    }
}

impl CompletionTarget {
    pub fn with_catalog_pin(mut self, pin: CatalogPin) -> Self {
        self.catalog_pin = Some(pin);
        self
    }

    pub(crate) fn language_artifacts(&self) -> Option<Arc<BuildArtifacts>> {
        self.catalog_pin.as_ref().map(|pin| pin.0.clone())
    }

    pub fn edit(&self, range: Range<usize>, text: String) -> EditorBatch {
        EditorBatch {
            id: self.id,
            epoch: self.epoch,
            generation: self.generation,
            revision: self.revision,
            commands: vec![EditorInput::ReplaceRange { range, text }],
        }
    }
}

struct HoconRequest {
    relative_path: PathBuf,
    overlays: HoconOverlays,
}

impl CompletionRequest {
    pub(crate) fn language_document(
        &self,
    ) -> Option<(
        &'static crate::extensions::languages::Provider,
        crate::workspace::PreviewText,
    )> {
        self.language.clone()
    }

    /// Вызывается только фоновым IO. Используем тот же проверяющий JAR
    /// сервис, что существующий справочник материалов, без запуска Java.
    pub(crate) fn resolve(
        self,
        repository: Result<ProjectRepository, crate::domain::projects::ProjectError>,
    ) -> CompletionOutcome {
        if let Some(hocon_request) = self.hocon {
            let mut loader = crate::project_io::hocon_load::HoconLoader::new(
                &self.target.binding,
                &hocon_request.overlays,
            );
            // Пока разбору достаточно текущего буфера, даже каталог
            // проектов не читается. Привязка проверяется перед первым
            // реальным обращением к локальному include.
            let mut project = None;
            if let Some(context) = hocon::resolver::complete_substitution(
                &hocon_request.relative_path,
                &self.text,
                self.target.caret,
                |path, remaining| {
                    let project = project.get_or_insert_with(|| {
                        repository.as_ref().ok().and_then(|repository| {
                            repository
                                .with_project(&self.target.project, |project| {
                                    project.check_binding(&self.target.binding)?;
                                    Ok(project.clone())
                                })
                                .ok()
                        })
                    });
                    project
                        .as_ref()
                        .map_or(hocon::resolver::Load::Unknown, |project| {
                            loader.load(project, path, remaining)
                        })
                },
            ) {
                let quoted = self.text[context.range.clone()]
                    .trim_start()
                    .starts_with('"');
                return CompletionOutcome::Ready(CompletionItems {
                    range: context.range,
                    prefix: context.prefix,
                    needs_colon: false,
                    case: CompletionCase::Preserve,
                    candidates: context
                        .candidates
                        .into_iter()
                        .map(|name| CompletionCandidate {
                            name,
                            insertion: CandidateInsertion::HoconPath { quoted },
                            right_text: None,
                        })
                        .collect(),
                });
            }
        }
        let Some(provider) = self.provider else {
            return CompletionOutcome::NoContext;
        };
        let plan = if self.file_kind == FileKind::Yaml {
            provider.plan(&self.text, self.target.caret)
        } else if matches!(provider, CompletionProvider::MaterialValue) {
            material_plan(self.file_kind, &self.text, self.target.caret)
        } else {
            None
        };
        let Some(context) = plan else {
            return CompletionOutcome::NoContext;
        };
        let (source, default_lowercase, filter, legacy) = match context.source {
            CompletionSource::StaticValues(values) => {
                return CompletionOutcome::Ready(CompletionItems {
                    range: context.range,
                    needs_colon: false,
                    candidates: values.into_iter().map(CompletionCandidate::from).collect(),
                    prefix: context.prefix,
                    case: CompletionCase::Preserve,
                });
            }
            CompletionSource::DeclaredKeys(keys) => {
                return CompletionOutcome::Ready(CompletionItems::declared_keys(
                    context.range,
                    context.prefix,
                    context.needs_colon,
                    keys,
                ));
            }
            CompletionSource::Materials { default_lowercase } => (
                CatalogSource::BukkitMaterials,
                default_lowercase,
                None,
                true,
            ),
            CompletionSource::Catalog {
                source,
                default_lowercase,
                filter,
            } => (source, default_lowercase, filter, false),
        };
        let Some(pin) = self.catalog_pin else {
            // Подтверждение артефактов уже имеет собственный статус.
            // Не запускаем дополнительную инспекцию и не сообщаем ложную ошибку.
            return CompletionOutcome::NoContext;
        };
        let names = match source {
            CatalogSource::MinecraftSounds => {
                if self.sound_pending {
                    return CompletionOutcome::NoContext;
                }
                let catalog = match self.sound_catalog {
                    Some(catalog) => Ok(catalog),
                    None => match pin.0.core() {
                        CoreDetection::Detected { core } => match core.minecraft_version.as_deref()
                        {
                            Some(version) => SoundRepository::local()
                                .ok_or(Key::ResourcesErrorStorage)
                                .and_then(|repo| {
                                    repo.load(version, &AtomicBool::new(false))
                                        .map_err(|error| {
                                            super::resource_browser::resource_error_key(error)
                                                .unwrap_or(Key::ResourcesNoAssets)
                                        })
                                        .and_then(|catalog| catalog.ok_or(Key::ResourcesNoAssets))
                                }),
                            None => Err(Key::ResourcesNoVersion),
                        },
                        _ => Err(Key::ResourcesNoVersion),
                    },
                };
                catalog.map(|catalog| {
                    catalog
                        .events()
                        .iter()
                        .map(|event| event.id.to_string())
                        .collect()
                })
            }
            source => {
                let kind = match source {
                    CatalogSource::BukkitMaterials => CatalogKind::Materials,
                    CatalogSource::BukkitParticles => CatalogKind::Particles,
                    CatalogSource::BukkitPotionEffects => CatalogKind::PotionEffects,
                    CatalogSource::BukkitSounds => CatalogKind::BukkitSounds,
                    CatalogSource::MinecraftSounds => unreachable!(),
                };
                repository
                    .map_err(MaterialError::Project)
                    .and_then(|repo| {
                        MaterialCatalog::load_catalog_from_core(
                            &repo,
                            self.target.project,
                            &self.target.binding,
                            kind,
                        )
                    })
                    .and_then(|catalog| {
                        if matches!(pin.0.core(), CoreDetection::Detected { core } if core.kind == catalog.core && core.minecraft_version == catalog.minecraft_version) {
                            Ok(catalog.names)
                        } else {
                            Err(MaterialError::InvalidSource)
                        }
                    })
                    .map_err(|error| catalog_error(source, error))
            }
        };
        let result = names.map(|names| {
            let case = if source == CatalogSource::BukkitMaterials {
                CompletionCase::FollowLastAsciiLetter { default_lowercase }
            } else {
                CompletionCase::Preserve
            };
            let candidates = if legacy {
                let mut candidates = catalog_candidates(names);
                if context.needs_quotes {
                    for candidate in &mut candidates {
                        candidate.insertion = CandidateInsertion::QuotedMaterial;
                    }
                }
                candidates
            } else {
                dynamic_candidates(names, source, filter.as_ref())
            };
            CompletionItems {
                range: context.range,
                needs_colon: context.needs_colon,
                candidates,
                prefix: context.prefix,
                case,
            }
        });
        CompletionOutcome::Catalog { pin, result }
    }
}

fn catalog_error(source: CatalogSource, error: MaterialError) -> Key {
    let material = source == CatalogSource::BukkitMaterials;
    match error {
        MaterialError::Project(_) => Key::ProjectIoError,
        MaterialError::UnrecognizedCore => Key::MaterialsUnknownCore,
        MaterialError::UnsupportedCore if material => Key::MaterialsUnsupportedCore,
        MaterialError::UnsupportedCore => Key::CompletionCatalogUnsupported,
        MaterialError::NoSource => Key::MaterialsNoSource,
        MaterialError::InvalidSource if material => Key::MaterialsInvalidSource,
        MaterialError::InvalidSource => Key::CompletionCatalogInvalid,
        MaterialError::Ambiguous if material => Key::MaterialsAmbiguous,
        MaterialError::Ambiguous => Key::CompletionCatalogAmbiguous,
    }
}

fn dynamic_candidates(
    names: Vec<String>,
    source: CatalogSource,
    filter: Option<&CatalogValueFilter<'_>>,
) -> Vec<CompletionCandidate> {
    names
        .into_iter()
        .filter_map(|name| {
            // LEGACY_* — только прежнее правило именно материалов, не
            // универсальный фильтр Bukkit Sound/Particle/PotionEffectType.
            if source == CatalogSource::BukkitMaterials && name.starts_with("LEGACY_") {
                return None;
            }
            let accepts = |name: &str| filter.is_none_or(|filter| filter.accepts(name));
            let uppercase = accepts(&name);
            let lowercase = if source == CatalogSource::BukkitMaterials && filter.is_some() {
                accepts(&name.to_ascii_lowercase())
            } else {
                uppercase
            };
            if !uppercase && !lowercase {
                return None;
            }
            Some(CompletionCandidate {
                name,
                right_text: None,
                insertion: CandidateInsertion::Catalog {
                    source,
                    value: filter.is_some(),
                    uppercase,
                    lowercase,
                },
            })
        })
        .collect()
}

fn catalog_candidates(names: Vec<String>) -> Vec<CompletionCandidate> {
    names
        .into_iter()
        .filter(|name| !name.starts_with("LEGACY_"))
        .map(CompletionCandidate::from)
        .collect()
}

impl CompletionItems {
    fn declared_keys(
        range: Range<usize>,
        prefix: String,
        needs_colon: bool,
        keys: Vec<&str>,
    ) -> Self {
        Self {
            range,
            needs_colon,
            candidates: keys
                .into_iter()
                .map(|name| CompletionCandidate {
                    name: name.to_owned(),
                    right_text: None,
                    insertion: CandidateInsertion::DeclaredKey,
                })
                .collect(),
            prefix,
            case: CompletionCase::Preserve,
        }
    }

    /// Одно представление имени для показа и принятия. Материалы ядра
    /// канонически UPPERCASE; нижний регистр создаём только для отображаемого
    /// элемента или при вставке. Последняя ASCII-буква текущего префикса
    /// определяет регистр, а до появления букв действует default SDK.
    pub fn display_name(&self, index: usize) -> Option<Cow<'_, str>> {
        let candidate = self.candidates.get(index)?;
        let name = &candidate.name;
        if matches!(candidate.insertion, CandidateInsertion::HoconPath { .. })
            && hocon_escaped_display(name)
        {
            return Some(Cow::Owned(hocon::substitution_literal(name, true)));
        }
        if !matches!(self.case, CompletionCase::FollowLastAsciiLetter { .. }) {
            return Some(Cow::Borrowed(name));
        }
        let lowercase = self.lowercase();
        Some(
            if lowercase && name.bytes().any(|b| b.is_ascii_uppercase()) {
                Cow::Owned(name.to_ascii_lowercase())
            } else if !lowercase && name.bytes().any(|b| b.is_ascii_lowercase()) {
                Cow::Owned(name.to_ascii_uppercase())
            } else {
                Cow::Borrowed(name)
            },
        )
    }

    fn insertion(&self) -> Option<&CandidateInsertion> {
        self.candidates
            .first()
            .map(|candidate| &candidate.insertion)
    }

    /// Предварительный допуск клавиатурного текста. После изменения
    /// `refresh_completion` подтверждает весь неизменный внешний диапазон
    /// и полный допустимый токен; никакая структурная вставка не наследует
    /// открытый lookup. Старый ASCII-фильтр материалов сохранён.
    pub fn accepts_typing(&self, text: &str) -> bool {
        if text.len() > 256 || text.chars().any(char::is_control) {
            return false;
        }
        match self.insertion() {
            Some(CandidateInsertion::Catalog {
                source: CatalogSource::MinecraftSounds,
                ..
            }) => text.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'_' | b'-' | b'.' | b':' | b'/')
            }),
            Some(
                CandidateInsertion::Literal(_)
                | CandidateInsertion::DeclaredKey
                | CandidateInsertion::HoconPath { .. },
            ) => true,
            _ => text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
        }
    }

    fn lowercase(&self) -> bool {
        let CompletionCase::FollowLastAsciiLetter { default_lowercase } = self.case else {
            return false;
        };
        self.prefix
            .bytes()
            .rev()
            .find(u8::is_ascii_alphabetic)
            .map_or(default_lowercase, |letter| letter.is_ascii_lowercase())
    }

    fn candidate_applicable(&self, candidate: &CompletionCandidate) -> bool {
        match candidate.insertion {
            CandidateInsertion::Catalog {
                uppercase,
                lowercase,
                ..
            } => {
                if self.lowercase() {
                    lowercase
                } else {
                    uppercase
                }
            }
            _ => true,
        }
    }

    /// Для скаляра SDK заменяем весь доказанный токен (включая кавычки),
    /// иначе остаток прошлого значения может изменить его тип/синтаксис.
    /// Для материалов сохраняем точное прежнее различие Enter/Tab.
    pub fn replacement(
        &self,
        index: usize,
        caret: usize,
        replace_suffix: bool,
    ) -> Option<(Range<usize>, String)> {
        let candidate = self.candidates.get(index)?;
        if !self.candidate_applicable(candidate) {
            return None;
        }
        match &candidate.insertion {
            CandidateInsertion::Literal(literal)
            | CandidateInsertion::LanguageProvider(literal) => {
                return Some((self.range.clone(), literal.to_string()));
            }
            CandidateInsertion::Catalog { .. } | CandidateInsertion::DeclaredKey => {
                let name = self.display_name(index)?;
                let quote = match candidate.insertion {
                    CandidateInsertion::Catalog { value, .. } => value,
                    CandidateInsertion::DeclaredKey => {
                        // Bukkit-конфиг может читаться и YAML 1.1. Имена
                        // схемы остаются String для обоих вариантов YAML.
                        name.as_bytes().first().is_some_and(u8::is_ascii_digit)
                            || ["y", "n", "yes", "no", "on", "off"]
                                .iter()
                                .any(|alias| name.eq_ignore_ascii_case(alias))
                    }
                    _ => unreachable!(),
                };
                let mut text = catalog_string_literal(&name, quote);
                if self.needs_colon {
                    text.push_str(": ");
                }
                return Some((self.range.clone(), text));
            }
            CandidateInsertion::HoconPath { quoted } => {
                return Some((
                    self.range.clone(),
                    hocon::substitution_literal(&candidate.name, *quoted),
                ));
            }
            CandidateInsertion::QuotedMaterial => {
                let name = self.display_name(index)?;
                return Some((self.range.clone(), format!("\"{name}\"")));
            }
            CandidateInsertion::LegacyMaterial => {}
        }
        let mut text = self.display_name(index)?.into_owned();
        if self.needs_colon {
            text.push_str(": ");
        }
        let range = if replace_suffix {
            self.range.clone()
        } else {
            self.range.start..caret
        };
        Some((range, text))
    }

    /// Каталог получен от ядра ровно один раз за сеанс подсказки.
    /// Сначала непосредственные префиксы, затем подстроки и совпадения
    /// по частям имён (в том числе d_b → diamond_block).
    pub fn matching_indices(&self) -> Vec<usize> {
        let mut matches: Vec<_> = self
            .candidates
            .iter()
            .enumerate()
            .filter_map(|(index, candidate)| {
                if !self.candidate_applicable(candidate) {
                    return None;
                }
                let rank = if matches!(
                    candidate.insertion,
                    CandidateInsertion::Literal(_)
                        | CandidateInsertion::DeclaredKey
                        | CandidateInsertion::HoconPath { .. }
                        | CandidateInsertion::Catalog {
                            source: CatalogSource::MinecraftSounds,
                            ..
                        }
                ) {
                    match_static_text(&candidate.name, &self.prefix, None)
                } else {
                    match_text(&candidate.name, &self.prefix, None)
                };
                rank.map(|rank| (rank, index))
            })
            .collect();
        matches.sort_unstable();
        matches.into_iter().map(|(_, index)| index).collect()
    }

    pub fn matching_fragments(&self, index: usize) -> Vec<Range<usize>> {
        let mut parts = Vec::new();
        if let Some(candidate) = self.candidates.get(index) {
            // Экранированный вид пустого/управляющего имени имеет иные
            // байтовые координаты. Не рисуем фрагменты исходной строки в нём.
            if matches!(candidate.insertion, CandidateInsertion::HoconPath { .. })
                && hocon_escaped_display(&candidate.name)
            {
                return parts;
            }
            if matches!(
                candidate.insertion,
                CandidateInsertion::Literal(_)
                    | CandidateInsertion::DeclaredKey
                    | CandidateInsertion::HoconPath { .. }
                    | CandidateInsertion::Catalog {
                        source: CatalogSource::MinecraftSounds,
                        ..
                    }
            ) {
                match_static_text(&candidate.name, &self.prefix, Some(&mut parts));
            } else {
                match_text(&candidate.name, &self.prefix, Some(&mut parts));
            }
        }
        parts
    }
}

fn hocon_escaped_display(name: &str) -> bool {
    name.is_empty() || name.chars().any(char::is_control)
}

/// Произвольные строки SDK, не имена ASCII enum: не делим UTF-8
/// символы на байты при fuzzy-поиске и подсветке.
fn match_static_text(
    name: &str,
    prefix: &str,
    fragments: Option<&mut Vec<Range<usize>>>,
) -> Option<(u8, usize)> {
    if prefix.is_empty() {
        return Some((0, 0));
    }
    let start = name.find(prefix).or_else(|| {
        if name.is_ascii() && prefix.is_ascii() {
            name.as_bytes()
                .windows(prefix.len())
                .position(|part| part.eq_ignore_ascii_case(prefix.as_bytes()))
        } else {
            None
        }
    })?;
    if let Some(fragments) = fragments {
        fragments.push(start..start + prefix.len());
    }
    Some((if start == 0 { 0 } else { 2 }, start))
}

/// Границы слов для ASCII-имён материалов. Допускаются непрерывные
/// совпадения внутри слова, но пропуск внутри одного слова запрещён:
/// `db` находит diamond_block, а `dmd` не находит diamond.
fn is_hump_start(name: &[u8], index: usize) -> bool {
    index == 0
        || name[index] == b'_'
        || name[index - 1] == b'_'
        || (name[index].is_ascii_digit() && !name[index - 1].is_ascii_digit())
}

fn match_text(
    name: &str,
    prefix: &str,
    mut fragments: Option<&mut Vec<Range<usize>>>,
) -> Option<(u8, usize)> {
    if prefix.is_empty() {
        return Some((0, 0));
    }
    let (name, prefix) = (name.as_bytes(), prefix.as_bytes());
    if name.len() < prefix.len() {
        return None;
    }
    if let Some(start) = name
        .windows(prefix.len())
        .position(|part| part.eq_ignore_ascii_case(prefix))
    {
        let rank = if start == 0 {
            0
        } else if is_hump_start(name, start) {
            1
        } else {
            2
        };
        if let Some(parts) = fragments {
            parts.push(start..start + prefix.len());
        }
        return Some((rank, start));
    }
    let mut chars = name.iter();
    if !prefix
        .iter()
        .all(|b| chars.any(|c| c.eq_ignore_ascii_case(b)))
    {
        return None;
    }

    // Имена enum ограничены 160 байтами. Считаем достижимые суффиксы
    // справа налево за O(m*n), без backtracking и аллокаций при ранжировании.
    // Для подсветки только видимой строки сохраняем переходы между знаками.
    const NONE: u8 = u8::MAX;
    const WIDTH: usize = NONE as usize;
    if name.len() > WIDTH {
        return None;
    }
    let mut suffix = [NONE; WIDTH];
    let mut current = [NONE; WIDTH];
    let mut steps = fragments
        .as_ref()
        .map(|_| vec![NONE; prefix.len().saturating_sub(1) * name.len()]);
    for (i, &letter) in prefix.iter().enumerate().rev() {
        let mut next_hump = None;
        for (j, &ch) in name.iter().enumerate().rev() {
            current[j] = NONE;
            if ch.eq_ignore_ascii_case(&letter) {
                if i + 1 == prefix.len() {
                    current[j] = j as u8;
                } else if let Some(next) = (j + 1 < name.len() && suffix[j + 1] != NONE)
                    .then_some(j + 1)
                    .or(next_hump)
                {
                    current[j] = suffix[next];
                    if let Some(steps) = &mut steps {
                        steps[i * name.len() + j] = next as u8;
                    }
                }
            }
            if suffix[j] != NONE && is_hump_start(name, j) {
                next_hump = Some(j);
            }
        }
        std::mem::swap(&mut suffix, &mut current);
    }
    let (start, gap) = suffix[..name.len()]
        .iter()
        .enumerate()
        .filter(|&(_, &end)| end != NONE)
        .map(|(start, &end)| (start, end as usize + 1 - start - prefix.len()))
        .min_by_key(|&(start, gap)| (!is_hump_start(name, start), gap, start))?;
    if let (Some(parts), Some(steps)) = (fragments.take(), steps) {
        let mut index = start;
        let mut part = index..index + 1;
        for i in 0..prefix.len() - 1 {
            index = steps[i * name.len() + index] as usize;
            if index == part.end {
                part.end += 1;
            } else {
                parts.push(part);
                part = index..index + 1;
            }
        }
        parts.push(part);
    }
    Some((3, gap))
}

fn updated_range(
    before: &str,
    after: &str,
    range: Range<usize>,
    caret: usize,
) -> Option<Range<usize>> {
    // Доказываем, что изменения ограничены прежним ключом. Не строим новый
    // CST и не перечитываем JAR на каждую введённую букву.
    let leading = before.get(..range.start)?;
    let trailing = before.get(range.end..)?;
    let end = after.len().checked_sub(trailing.len())?;
    if end < range.start
        || caret < range.start
        || caret > end
        || !after.starts_with(leading)
        || !after.ends_with(trailing)
    {
        return None;
    }
    Some(range.start..end)
}

fn updated_key(
    before: &str,
    after: &str,
    range: Range<usize>,
    caret: usize,
) -> Option<(Range<usize>, String)> {
    let range = updated_range(before, after, range, caret)?;
    let key = after.get(range.clone())?;
    if key.len() > 256 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let prefix = after.get(range.start..caret)?.to_owned();
    Some((range, prefix))
}

impl Presentation {
    fn completion_target(&self) -> Option<CompletionTarget> {
        let (target, editable) = self.editor_input_target()?;
        if !editable {
            return None;
        }
        let view = self.workspace.editor_buffer_view(target.id)?;
        if view.primary.anchor != view.primary.head {
            return None;
        }
        let (project, root, source) = self.registered_file(target.id)?;
        let language_provider =
            crate::extensions::languages::matching(source.relative_path()).is_some();
        if !language_provider
            && !matches!(
                FileKind::from_path(source.relative_path()),
                FileKind::Yaml
                    | FileKind::Hocon
                    | FileKind::Json
                    | FileKind::Toml
                    | FileKind::Properties
            )
        {
            return None;
        }
        Some(CompletionTarget {
            hocon_generation: None,
            language_provider,
            language_generation: language_provider
                .then_some(self.language_generation)
                .flatten(),
            id: target.id,
            epoch: target.epoch,
            generation: target.generation,
            revision: target.revision,
            caret: view.displayed_caret,
            project: project.id(),
            binding: root.binding(),
            catalog_pin: if language_provider {
                root.confirmed_artifacts_arc().map(CatalogPin)
            } else {
                None
            },
        })
    }

    #[cfg(feature = "test-support")]
    pub fn completion_target_for_test(&self) -> Option<CompletionTarget> {
        self.completion_target()
    }

    pub fn completion_request(&self, build_pending: bool) -> Option<CompletionRequest> {
        let mut target = self.completion_target()?;
        let (_, root, source) = self.registered_file(target.id)?;
        let file_kind = FileKind::from_path(source.relative_path());
        let preview = self.workspace.document(target.id)?;
        if let Some(provider) = crate::extensions::languages::matching(source.relative_path()) {
            return Some(CompletionRequest {
                target,
                provider: None,
                file_kind,
                text: preview.text.clone(),
                catalog_pin: None,
                sound_catalog: None,
                sound_pending: false,
                hocon: None,
                language: Some((provider, preview)),
            });
        }
        let text = preview.text;
        let substitution =
            file_kind == FileKind::Hocon && hocon::substitution_trigger(&text, target.caret);
        let hocon = if substitution {
            target.hocon_generation = Some(self.hocon_lookup_generation);
            Some(HoconRequest {
                relative_path: source.relative_path().to_owned(),
                overlays: self.hocon_overlays(target.id, source.root_id()),
            })
        } else {
            None
        };
        // Явный lookup сохраняет прежний провайдер и может обратиться к
        // нему, если лексически вероятная подстановка не подтверждена.
        let provider = crate::extensions::installed().and_then(|registry| {
            completion_provider(
                registry,
                source.relative_path(),
                root.confirmed_artifacts()
                    .filter(|artifacts| !build_pending && artifacts.plugins_complete())
                    .map(|artifacts| artifacts.plugins()),
            )
        });
        if provider.is_none() && hocon.is_none() {
            return None;
        }
        let catalog_pin = if provider.is_some_and(CompletionProvider::uses_catalog) {
            root.confirmed_artifacts_arc().map(CatalogPin)
        } else {
            None
        };
        let (sound_catalog, sound_pending) = if provider
            .is_some_and(CompletionProvider::uses_minecraft_sounds)
            && catalog_pin.is_some()
        {
            self.minecraft_font_version(root)
                .map_or((None, false), |version| {
                    self.resources.completion_sound_snapshot(
                        target.project,
                        &target.binding,
                        target.epoch,
                        version,
                    )
                })
        } else {
            (None, false)
        };
        Some(CompletionRequest {
            target,
            provider,
            file_kind: FileKind::from_path(source.relative_path()),
            text,
            catalog_pin,
            sound_catalog,
            sound_pending,
            hocon,
            language: None,
        })
    }

    pub fn completion_snapshot(&self, target: &CompletionTarget) -> Option<TextSource> {
        if !self.completion_current(target) {
            return None;
        }
        Some(self.workspace.document(target.id)?.text)
    }

    pub fn refresh_completion(
        &self,
        old: &CompletionTarget,
        before: &TextSource,
        items: &mut CompletionItems,
    ) -> Option<CompletionTarget> {
        let mut target = self.completion_target()?;
        if !self.completion_dependencies_current(old)
            || target.id != old.id
            || target.epoch != old.epoch
            || target.generation != old.generation
            || target.project != old.project
            || target.binding != old.binding
        {
            return None;
        }
        let after = self.workspace.document(target.id)?.text;
        let (range, prefix) = match items.insertion() {
            Some(CandidateInsertion::HoconPath { .. }) | None if old.hocon_generation.is_some() => {
                let range = updated_range(before, &after, items.range.clone(), target.caret)?;
                let raw = after.get(range.clone())?;
                let caret = target.caret.checked_sub(range.start)?;
                let prefix = hocon::substitution_segment_prefix(raw, caret)?;
                let quoted = raw.trim_start().starts_with('"');
                if matches!(items.insertion(), Some(CandidateInsertion::HoconPath { quoted: old }) if *old != quoted)
                {
                    for candidate in &mut items.candidates {
                        candidate.insertion = CandidateInsertion::HoconPath { quoted };
                    }
                }
                (range, prefix)
            }
            Some(CandidateInsertion::LanguageProvider(_)) => {
                let range = updated_range(before, &after, items.range.clone(), target.caret)?;
                let raw = after.get(range.clone())?;
                if raw.len() > 512 || raw.contains(['\n', '\r']) {
                    return None;
                }
                (
                    range.clone(),
                    after.get(range.start..target.caret)?.to_owned(),
                )
            }
            Some(
                CandidateInsertion::Literal(_)
                | CandidateInsertion::Catalog { .. }
                | CandidateInsertion::DeclaredKey,
            ) => {
                let range = updated_range(before, &after, items.range.clone(), target.caret)?;
                let raw = after.get(range.clone())?;
                let caret = target.caret.checked_sub(range.start)?;
                let prefix = if matches!(
                    items.insertion(),
                    Some(CandidateInsertion::Catalog {
                        source: CatalogSource::MinecraftSounds,
                        ..
                    })
                ) {
                    yaml::resource_value_completion_prefix(raw, caret)?
                } else if matches!(items.insertion(), Some(CandidateInsertion::DeclaredKey)) {
                    yaml::schema_key_completion_prefix(raw, caret)?
                } else {
                    yaml::value_completion_prefix(raw, caret)?
                };
                (range, prefix)
            }
            _ => updated_key(before, &after, items.range.clone(), target.caret)?,
        };
        target.catalog_pin = old.catalog_pin.clone();
        target.hocon_generation = old.hocon_generation;
        items.range = range;
        items.prefix = prefix;
        Some(target)
    }

    fn completion_dependencies_current(&self, target: &CompletionTarget) -> bool {
        if target
            .hocon_generation
            .is_some_and(|generation| generation != self.hocon_lookup_generation)
        {
            return false;
        }
        if target.language_provider {
            if target.language_generation != self.language_generation {
                return false;
            }
            let current = self
                .registered_file(target.id)
                .and_then(|(_, root, _)| root.confirmed_artifacts_arc())
                .map(CatalogPin);
            return current == target.catalog_pin;
        }
        target.catalog_pin.as_ref().is_none_or(|pin| {
            self.registered_file(target.id)
                .and_then(|(_, root, _)| root.confirmed_artifacts())
                .is_some_and(|current| std::ptr::eq(current, pin.0.as_ref()))
        })
    }

    pub fn completion_current(&self, target: &CompletionTarget) -> bool {
        let Some(mut current) = self.completion_target() else {
            return false;
        };
        current.catalog_pin = target.catalog_pin.clone();
        current.hocon_generation = target.hocon_generation;
        current == *target && self.completion_dependencies_current(target)
    }
}

#[cfg(test)]
mod tests;
