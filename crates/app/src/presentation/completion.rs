//! Контекстная подсказка YAML. Запрос привязан к документу, ревизии и корню.
use std::{
    borrow::Cow,
    ops::Range,
    path::{Component, Path},
};

use msstudio_extensions::{Manifest, Registry};

use super::{EditorBatch, EditorInput, Presentation};
use crate::{
    domain::{
        editor_engine::Revision,
        project_files::FileKind,
        projects::{
            MaterialCatalog, MaterialError, PluginJar, ProjectId, ProjectRepository, RootBinding,
        },
        yaml,
    },
    localization::Key,
    workspace::{FileId, TextSource},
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
}

pub struct CompletionRequest {
    pub target: CompletionTarget,
    provider: CompletionProvider<'static>,
    text: TextSource,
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

/// Единая форма вставки для обоих источников Bukkit Material.
struct CompletionPlan {
    range: Range<usize>,
    prefix: String,
    needs_colon: bool,
    default_lowercase: bool,
}

impl CompletionProvider<'_> {
    fn plan(self, text: &str, caret: usize) -> Option<CompletionPlan> {
        match self {
            Self::Extension(manifest) => {
                let context = yaml::key_completion_context(text, caret)?;
                let rule = manifest.key_completion(&context.mapping_path)?;
                match rule.source() {
                    msstudio_extensions::KeyCompletionSource::BukkitMaterials => {
                        Some(CompletionPlan {
                            range: context.range,
                            prefix: context.prefix,
                            needs_colon: context.needs_colon,
                            default_lowercase: rule.lowercase(),
                        })
                    }
                }
            }
            Self::MaterialValue => {
                let context = yaml::material_value_context(text, caret)?;
                Some(CompletionPlan {
                    range: context.range,
                    prefix: context.prefix,
                    needs_colon: false,
                    default_lowercase: false,
                })
            }
        }
    }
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
}

impl From<String> for CompletionCandidate {
    fn from(name: String) -> Self {
        Self {
            name,
            right_text: None,
        }
    }
}

impl From<&str> for CompletionCandidate {
    fn from(name: &str) -> Self {
        Self::from(name.to_owned())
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
}

impl CompletionTarget {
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

impl CompletionRequest {
    /// Вызывается только фоновым IO. Используем тот же проверяющий JAR
    /// сервис, что существующий справочник материалов, без запуска Java.
    pub(crate) fn resolve(
        self,
        repository: Result<ProjectRepository, crate::domain::projects::ProjectError>,
    ) -> CompletionOutcome {
        let Some(context) = self.provider.plan(&self.text, self.target.caret) else {
            return CompletionOutcome::NoContext;
        };
        let result = repository.map_err(MaterialError::Project).and_then(|repo| {
            MaterialCatalog::load_from_core(&repo, self.target.project, &self.target.binding)
        });
        let case = CompletionCase::FollowLastAsciiLetter {
            default_lowercase: context.default_lowercase,
        };
        match result {
            Ok(catalog) => {
                let candidates = catalog_candidates(catalog.names);
                CompletionOutcome::Ready(CompletionItems {
                    range: context.range,
                    needs_colon: context.needs_colon,
                    candidates,
                    prefix: context.prefix,
                    case,
                })
            }
            Err(error) => CompletionOutcome::Unavailable(match error {
                MaterialError::Project(_) => Key::ProjectIoError,
                MaterialError::UnrecognizedCore => Key::MaterialsUnknownCore,
                MaterialError::UnsupportedCore => Key::MaterialsUnsupportedCore,
                MaterialError::NoSource => Key::MaterialsNoSource,
                MaterialError::InvalidSource => Key::MaterialsInvalidSource,
                MaterialError::Ambiguous => Key::MaterialsAmbiguous,
            }),
        }
    }
}

fn catalog_candidates(names: Vec<String>) -> Vec<CompletionCandidate> {
    names
        .into_iter()
        .filter(|name| !name.starts_with("LEGACY_"))
        .map(CompletionCandidate::from)
        .collect()
}

impl CompletionItems {
    /// Одно представление имени для показа и принятия. Материалы ядра
    /// канонически UPPERCASE; нижний регистр создаём только для отображаемого
    /// элемента или при вставке. Последняя ASCII-буква текущего префикса
    /// определяет регистр, а до появления букв действует default SDK.
    pub fn display_name(&self, index: usize) -> Option<Cow<'_, str>> {
        let name = &self.candidates.get(index)?.name;
        let CompletionCase::FollowLastAsciiLetter { default_lowercase } = self.case else {
            return Some(Cow::Borrowed(name));
        };
        let lowercase = self
            .prefix
            .bytes()
            .rev()
            .find(u8::is_ascii_alphabetic)
            .map_or(default_lowercase, |letter| letter.is_ascii_lowercase());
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

    /// Каталог получен от ядра ровно один раз за сеанс подсказки.
    /// Сначала непосредственные префиксы, затем подстроки и совпадения
    /// по частям имён (в том числе d_b → diamond_block).
    pub fn matching_indices(&self) -> Vec<usize> {
        let mut matches: Vec<_> = self
            .candidates
            .iter()
            .enumerate()
            .filter_map(|(index, candidate)| {
                match_text(&candidate.name, &self.prefix, None).map(|rank| (rank, index))
            })
            .collect();
        matches.sort_unstable();
        matches.into_iter().map(|(_, index)| index).collect()
    }

    pub fn matching_fragments(&self, index: usize) -> Vec<Range<usize>> {
        let mut parts = Vec::new();
        if let Some(candidate) = self.candidates.get(index) {
            match_text(&candidate.name, &self.prefix, Some(&mut parts));
        }
        parts
    }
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

fn updated_key(
    before: &str,
    after: &str,
    range: Range<usize>,
    caret: usize,
) -> Option<(Range<usize>, String)> {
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
    let key = after.get(range.start..end)?;
    if key.len() > 256 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    Some((range.start..end, after.get(range.start..caret)?.to_owned()))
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
        if FileKind::from_path(source.relative_path()) != FileKind::Yaml {
            return None;
        }
        Some(CompletionTarget {
            id: target.id,
            epoch: target.epoch,
            generation: target.generation,
            revision: target.revision,
            caret: view.displayed_caret,
            project: project.id(),
            binding: root.binding(),
        })
    }

    #[cfg(feature = "test-support")]
    pub fn completion_target_for_test(&self) -> Option<CompletionTarget> {
        self.completion_target()
    }

    pub fn completion_request(&self, build_pending: bool) -> Option<CompletionRequest> {
        let target = self.completion_target()?;
        let (_, root, source) = self.registered_file(target.id)?;
        let provider = completion_provider(
            crate::extensions::installed()?,
            source.relative_path(),
            root.confirmed_artifacts()
                .filter(|artifacts| !build_pending && artifacts.plugins_complete())
                .map(|artifacts| artifacts.plugins()),
        )?;
        let text = self.workspace.document(target.id)?.text;
        Some(CompletionRequest {
            target,
            provider,
            text,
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
        let target = self.completion_target()?;
        if target.id != old.id
            || target.epoch != old.epoch
            || target.generation != old.generation
            || target.project != old.project
            || target.binding != old.binding
        {
            return None;
        }
        let after = self.workspace.document(target.id)?.text;
        let (range, prefix) = updated_key(before, &after, items.range.clone(), target.caret)?;
        items.range = range;
        items.prefix = prefix;
        Some(target)
    }

    pub fn completion_current(&self, target: &CompletionTarget) -> bool {
        self.completion_target().as_ref() == Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(name: &str, id: Option<&str>) -> PluginJar {
        use crate::domain::projects::{PluginFileState, PluginManifest, PluginPlatform};
        PluginJar {
            relative_path: "plugins/renamed.jar".into(),
            file_state: PluginFileState::Jar,
            manifests: vec![PluginManifest {
                platform: PluginPlatform::Bukkit,
                name: name.into(),
                id: id.map(str::to_owned),
                main_class: "demo.Plugin".into(),
                version: None,
                api_version: None,
                description: None,
                website: None,
                bootstrapper: None,
                loader: None,
                authors: vec![],
                provides: vec![],
                dependencies: vec![],
            }],
        }
    }

    #[test]
    fn generic_material_requires_proved_owner_without_installed_extension() {
        use msstudio_extensions::DisabledExtensions;
        let plugins = [
            plugin("ExamplePlugin", Some("example-id")),
            plugin("Other", None),
        ];
        let relative = Path::new("plugins/ExamplePlugin/nested/items.yml");
        let manifest = || {
            Manifest::parse(br#"{"api_version":1,"id":"dev.example","file":["plugins","example-id","config.yml"],"key_completions":[{"path":["items"],"source":"bukkit_materials","lowercase":true}]}"#).unwrap()
        };
        let mut registry = Registry::default();
        assert!(matches!(
            completion_provider(&registry, relative, Some(&plugins)),
            Some(CompletionProvider::MaterialValue)
        ));
        assert!(completion_provider(&registry, relative, None).is_none());
        for path in [
            "config.yml",
            "plugins/config.yml",
            "plugins/.paper-remapped/config.yml",
            "plugins/Unknown/config.yml",
        ] {
            assert!(
                completion_provider(&registry, Path::new(path), Some(&plugins)).is_none(),
                "{path}"
            );
        }
        let ambiguous = [plugin("ExamplePlugin", None), plugin("ExamplePlugin", None)];
        assert!(completion_provider(&registry, relative, Some(&ambiguous)).is_none());
        let mut multiple = plugin("ExamplePlugin", Some("common"));
        multiple
            .manifests
            .extend(plugin("Different", Some("common")).manifests);
        assert!(
            completion_provider(
                &registry,
                Path::new("plugins/common/config.yml"),
                Some(&[multiple])
            )
            .is_none()
        );
        registry.register(manifest()).unwrap();
        assert!(completion_provider(&registry, relative, Some(&plugins)).is_none());
        let target = Path::new("plugins/example-id/config.yml");
        let Some(CompletionProvider::Extension(active)) =
            completion_provider(&registry, target, Some(&plugins))
        else {
            panic!("exact active SDK manifest must win");
        };
        let provider = CompletionProvider::Extension(active);
        for key in ["material", "MATERIAL", "Material", "mAtErIaL"] {
            let text = format!("{key}: S");
            assert!(provider.plan(&text, text.len()).is_none());
        }
        let sdk = provider.plan("items:\n  DI", 11).unwrap();
        assert!(sdk.needs_colon && sdk.default_lowercase);
        assert!(matches!(
            completion_provider(
                &registry,
                Path::new("plugins/Other/config.yml"),
                Some(&plugins)
            ),
            Some(CompletionProvider::MaterialValue)
        ));
        let mut disabled = DisabledExtensions::default();
        disabled.set_enabled("dev.example", false).unwrap();
        let mut registry = Registry::for_startup(Some(&disabled));
        registry.register(manifest()).unwrap();
        assert!(completion_provider(&registry, target, Some(&plugins)).is_none());
        assert!(completion_provider(&registry, relative, Some(&plugins)).is_none());
        for key in ["material", "MATERIAL", "Material", "mAtErIaL"] {
            let text = format!("{key}: DiAM # keep");
            let value = CompletionProvider::MaterialValue.plan(&text, 12).unwrap();
            assert!(!value.needs_colon && !value.default_lowercase);
            assert_eq!(value.range, 10..14);
            assert_eq!(value.prefix, "Di");
        }
    }

    #[test]
    fn material_names_keep_canonical_catalog_and_use_last_letter_or_sdk_default() {
        let values = ["BRICK", "BRICKS", "LEGACY_BRICK", "STONE"]
            .map(str::to_owned)
            .to_vec();
        let mut items = CompletionItems {
            candidates: catalog_candidates(values),
            range: 0..2,
            needs_colon: true,
            prefix: String::new(),
            case: CompletionCase::FollowLastAsciiLetter {
                default_lowercase: true,
            },
        };
        for default_lowercase in [false, true] {
            items.case = CompletionCase::FollowLastAsciiLetter { default_lowercase };
            let default = if default_lowercase { "brick" } else { "BRICK" };
            for (prefix, expected) in [
                ("", default),
                ("_2", default),
                ("br", "brick"),
                ("BR", "BRICK"),
                ("bR", "BRICK"),
                ("Br", "brick"),
                ("bR_2", "BRICK"),
                ("Br_2", "brick"),
                ("_2B", "BRICK"),
                ("_2b", "brick"),
            ] {
                items.prefix = prefix.into();
                assert_eq!(items.display_name(0).as_deref(), Some(expected), "{prefix}");
                assert_eq!(
                    items
                        .candidates
                        .iter()
                        .map(|candidate| candidate.name.as_str())
                        .collect::<Vec<_>>(),
                    ["BRICK", "BRICKS", "STONE"]
                );
            }
            for prefix in ["br", "BR", "bR", "Br"] {
                items.prefix = prefix.into();
                assert_eq!(items.matching_indices(), [0, 1]);
                assert_eq!(
                    items.matching_fragments(0),
                    std::iter::once(0..2).collect::<Vec<_>>()
                );
            }
        }
        assert_eq!(items.display_name(99), None);
        assert!(
            items
                .candidates
                .iter()
                .all(|candidate| candidate.right_text.is_none())
        );
        // Любой другой источник оставляет собственный регистр неизменным.
        items.case = CompletionCase::Preserve;
        items.prefix = "br".into();
        assert_eq!(items.display_name(0).as_deref(), Some("BRICK"));
    }
    #[test]
    fn completion_ranks_prefixes_before_parts_and_highlights_separate_fragments() {
        let mut items = CompletionItems {
            candidates: [
                "dark_oak",
                "diamond_block",
                "block_diamond",
                "diamond_boots",
                "stone",
            ]
            .map(CompletionCandidate::from)
            .into_iter()
            .collect(),
            range: 0..3,
            needs_colon: true,
            prefix: "DIA".into(),
            case: CompletionCase::Preserve,
        };
        assert_eq!(items.matching_indices(), [1, 3, 2]);
        assert_eq!(
            items.matching_fragments(2),
            std::iter::once(6..9).collect::<Vec<_>>()
        );
        items.prefix = "di_b".into();
        assert_eq!(items.matching_indices(), [1, 3]);
        assert_eq!(items.matching_fragments(1), [0..2, 7..9]);
        assert!(items.matching_fragments(4).is_empty());
        items.prefix = "db".into();
        assert_eq!(items.matching_fragments(1), [0..1, 8..9]);
        items.prefix = "dmd".into();
        assert!(items.matching_indices().is_empty());

        let mut parts = Vec::new();
        assert_eq!(match_text("a_bx_bc", "abc", Some(&mut parts)), Some((3, 4)));
        assert_eq!(parts, [0..1, 5..7]);
    }

    #[test]
    fn only_key_edit_and_horizontal_caret_changes_keep_the_session() {
        let before = "items:\n  dia:\n    value: 1\n";
        let after = "items:\n  diam:\n    value: 1\n";
        assert_eq!(
            updated_key(before, after, 9..12, 13),
            Some((9..13, "diam".into()))
        );
        assert_eq!(
            updated_key(after, before, 9..13, 12),
            Some((9..12, "dia".into()))
        );
        assert_eq!(
            updated_key(before, before, 9..12, 10),
            Some((9..12, "d".into()))
        );
        assert_eq!(updated_key(before, after, 9..12, 3), None);
        assert_eq!(
            updated_key(before, "items:\n  diam:\n    value: 2\n", 9..12, 13),
            None
        );
        assert_eq!(
            updated_key(before, "items:\n  dia-:\n    value: 1\n", 9..12, 13),
            None
        );
    }
}
