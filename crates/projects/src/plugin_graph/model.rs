//! Канонический индекс дескрипторов. Не делает утверждений о загруженных классах.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf};

use super::{GraphError, reduction};
use crate::projects::{
    BuildArtifacts, CoreDetection, PluginDependency, PluginFileState, PluginLoadOrder,
    PluginLoadPhase, PluginManifest, PluginPlatform, ServerCoreKind,
};

const MAX_NODES: usize = 32_768;
const MAX_DECLARATIONS: usize = 65_536;
const MAX_FIELD_BYTES: usize = 256;
const MAX_PATH_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GraphSignature(pub [u8; 32]);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Present,
    Disabled,
    Missing,
    Unknown,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strength {
    OrderOnly,
    Soft,
    Hard,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Dependency,
    LoadBefore,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphNode {
    pub name: String,
    pub version: Option<String>,
    pub status: NodeStatus,
    pub aliases: Vec<String>,
    #[serde(with = "native_path")]
    pub jar: Option<PathBuf>,
    pub platforms: Vec<PluginPlatform>,
    pub candidates: Vec<usize>,
    pub bootstrapper: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub platform: PluginPlatform,
    pub dependency: PluginDependency,
}

impl Declaration {
    fn is_bukkit_softdepend(&self) -> bool {
        self.platform == PluginPlatform::Bukkit
            && self.dependency.required == Some(false)
            && self.dependency.load == Some(PluginLoadOrder::Before)
    }

    pub(crate) fn strength(&self) -> Strength {
        if self.platform == PluginPlatform::Bukkit
            && self.dependency.required == Some(false)
            && self.dependency.load == Some(PluginLoadOrder::After)
        {
            Strength::OrderOnly
        } else if self
            .dependency
            .required
            .unwrap_or(self.platform == PluginPlatform::Paper)
        {
            Strength::Hard
        } else {
            Strength::Soft
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphRelation {
    pub source: usize,
    pub target: usize,
    pub strength: Strength,
    pub kind: RelationKind,
    pub declarations: Vec<Declaration>,
    /// Подтверждённое противоречие обязательного порядка загрузки.
    pub cyclic: bool,
    pub cycle_phases: Vec<PluginLoadPhase>,
    pub optional_order_cycle_phases: Vec<PluginLoadPhase>,
    pub hard_presence_cycle: bool,
    /// Индекс противоположной связи только в подтверждённом взаимном конфликте.
    pub reciprocal: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyGraph {
    pub nodes: Vec<GraphNode>,
    pub relations: Vec<GraphRelation>,
    /// Собственный необязательный псевдоним — факт манифеста, а не связь между плагинами.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub self_provided: BTreeMap<usize, Vec<Declaration>>,
    pub displayed: Vec<usize>,
    pub complete: bool,
    pub runtime_known: bool,
    pub paper_loader: bool,
    pub legacy_paper: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GraphIssueKind {
    MissingRequired,
    DisabledRequired,
    AmbiguousRequired,
    UnknownRequired,
    MissingBootstrapProvider,
    LegacyHardCycle,
    PaperOrderCycle,
    PaperOptionalOrderCycle,
    HardDependencyCycle,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphIssue {
    pub kind: GraphIssueKind,
    pub relations: Vec<usize>,
    pub nodes: Vec<usize>,
    pub phase: Option<PluginLoadPhase>,
}

impl Declaration {
    /// Legacy ServerPluginProvider видит только required && joinClasspath
    /// в списке обязательных зависимостей Paper. Дескриптор остаётся Paper.
    pub(crate) fn required_for_loader(&self, legacy_paper: bool) -> bool {
        self.strength() == Strength::Hard
            && (!legacy_paper
                || self.platform != PluginPlatform::Paper
                || self.dependency.phase == Some(PluginLoadPhase::Bootstrap)
                || self.dependency.join_classpath.unwrap_or(true))
    }
}

impl DependencyGraph {
    pub fn issues(&self) -> Vec<GraphIssue> {
        if !self.runtime_known {
            return Vec::new();
        }
        let mut issues = Vec::new();
        for (index, relation) in self.relations.iter().enumerate() {
            if self.nodes[relation.source].status != NodeStatus::Present {
                continue;
            }
            let target = &self.nodes[relation.target];
            let mut phases = Vec::new();
            for decl in &relation.declarations {
                if !decl.required_for_loader(self.legacy_paper) {
                    continue;
                }
                let phase = decl.dependency.phase;
                let bootstrap = phase == Some(PluginLoadPhase::Bootstrap);
                if bootstrap && !self.nodes[relation.source].bootstrapper {
                    continue;
                }
                let kind = match target.status {
                    NodeStatus::Missing if self.complete => GraphIssueKind::MissingRequired,
                    NodeStatus::Disabled if self.complete => GraphIssueKind::DisabledRequired,
                    NodeStatus::Ambiguous => GraphIssueKind::AmbiguousRequired,
                    NodeStatus::Unknown | NodeStatus::Missing | NodeStatus::Disabled => {
                        GraphIssueKind::UnknownRequired
                    }
                    NodeStatus::Present if bootstrap && !target.bootstrapper && self.complete => {
                        GraphIssueKind::MissingBootstrapProvider
                    }
                    NodeStatus::Present if bootstrap && !target.bootstrapper => {
                        GraphIssueKind::UnknownRequired
                    }
                    NodeStatus::Present => continue,
                };
                if !phases.contains(&(phase, kind)) {
                    phases.push((phase, kind));
                    issues.push(GraphIssue {
                        kind,
                        relations: vec![index],
                        nodes: vec![relation.source, relation.target],
                        phase,
                    });
                }
            }
        }
        for (index, relation) in self.relations.iter().enumerate() {
            if relation.reciprocal.is_some_and(|other| other < index) {
                continue;
            }
            let mut relations = vec![index];
            if let Some(other) = relation.reciprocal {
                relations.push(other);
            }
            let mut nodes = vec![relation.source, relation.target];
            nodes.dedup();
            let mut ordered = Vec::new();
            for &phase in relations
                .iter()
                .flat_map(|&id| &self.relations[id].cycle_phases)
            {
                if ordered.contains(&phase) {
                    continue;
                }
                ordered.push(phase);
                let kind = if self.paper_loader
                    && (!self.legacy_paper || phase == PluginLoadPhase::Bootstrap)
                {
                    GraphIssueKind::PaperOrderCycle
                } else {
                    GraphIssueKind::LegacyHardCycle
                };
                issues.push(GraphIssue {
                    kind,
                    relations: relations.clone(),
                    nodes: nodes.clone(),
                    phase: Some(phase),
                });
            }
            let mut optional = Vec::new();
            for &phase in relations
                .iter()
                .flat_map(|&id| &self.relations[id].optional_order_cycle_phases)
            {
                if optional.contains(&phase) || ordered.contains(&phase) {
                    continue;
                }
                optional.push(phase);
                issues.push(GraphIssue {
                    kind: GraphIssueKind::PaperOptionalOrderCycle,
                    relations: relations.clone(),
                    nodes: nodes.clone(),
                    phase: Some(phase),
                });
            }
            if ordered.is_empty()
                && relations
                    .iter()
                    .any(|&id| self.relations[id].hard_presence_cycle)
            {
                issues.push(GraphIssue {
                    kind: GraphIssueKind::HardDependencyCycle,
                    relations,
                    nodes,
                    phase: None,
                });
            }
        }
        issues
    }

    /// Связи с диагностикой нельзя прятать как транзитивно избыточные.
    /// Для взаимного конфликта оба индекса соответствуют одной стрелке.
    pub(super) fn diagnostic_relations(&self) -> Vec<bool> {
        let mut marked = vec![false; self.relations.len()];
        for issue in self.issues() {
            for index in issue.relations {
                marked[index] = true;
                if let Some(other) = self.relations[index].reciprocal {
                    marked[other] = true;
                }
            }
        }
        marked
    }

    pub(super) fn valid(&self) -> bool {
        let n = self.nodes.len();
        if n > MAX_NODES
            || self.relations.len() > MAX_DECLARATIONS
            || self
                .relations
                .iter()
                .map(|r| r.declarations.len())
                .chain(self.self_provided.values().map(Vec::len))
                .sum::<usize>()
                > MAX_DECLARATIONS
            || self.displayed.len() > self.relations.len()
        {
            return false;
        }
        let field = |s: &str| {
            !s.is_empty() && s.len() <= MAX_FIELD_BYTES && !s.chars().any(char::is_control)
        };
        if !self.nodes.iter().all(|node| {
            field(&node.name)
                && node.version.as_deref().is_none_or(field)
                && node.aliases.iter().all(|s| field(s))
                && node.platforms.len() <= 4
                && !node.platforms.is_empty()
                && node.platforms.windows(2).all(|pair| pair[0] < pair[1])
                && node.jar.as_ref().is_none_or(|path| {
                    path.as_os_str().len() <= MAX_PATH_BYTES
                        && crate::project_files::safe_open::valid_relative_path(path)
                })
                && (node.jar.is_some()
                    == matches!(node.status, NodeStatus::Present | NodeStatus::Disabled))
                && node
                    .candidates
                    .iter()
                    .all(|&index| index < n && self.nodes[index].jar.is_some())
                && (node.status == NodeStatus::Ambiguous || node.candidates.is_empty())
        }) {
            return false;
        }
        if !self.self_provided.iter().all(|(index, decls)| {
            self.nodes.get(*index).is_some_and(|node| {
                node.jar.is_some()
                    && node.platforms.contains(&PluginPlatform::Bukkit)
                    && !decls.is_empty()
                    && decls.windows(2).all(|pair| pair[0] < pair[1])
                    && decls.iter().all(|d| {
                        let name = lookup_name(d.platform, &d.dependency.name);
                        d.is_bukkit_softdepend()
                            && field(&d.dependency.name)
                            && name != lookup_name(d.platform, &node.name)
                            && node.aliases.binary_search(&name).is_ok()
                    })
            })
        }) {
            return false;
        }
        self.relations
            .windows(2)
            .all(|pair| (pair[0].source, pair[0].target) < (pair[1].source, pair[1].target))
            && self.relations.iter().enumerate().all(|(index, relation)| {
                relation.source < n
                    && relation.target < n
                    && self.nodes[relation.source].jar.is_some()
                    && !relation.declarations.is_empty()
                    && relation
                        .declarations
                        .iter()
                        .all(|d| field(&d.dependency.name))
                    && relation
                        .declarations
                        .iter()
                        .map(Declaration::strength)
                        .max()
                        == Some(relation.strength)
                    && (relation.kind == RelationKind::LoadBefore)
                        == (relation.strength == Strength::OrderOnly)
                    && relation.reciprocal.is_none_or(|other| {
                        other != index
                            && (relation.cyclic || relation.hard_presence_cycle)
                            && self.relations.get(other).is_some_and(|peer| {
                                (peer.cyclic || peer.hard_presence_cycle)
                                    && peer.reciprocal == Some(index)
                                    && peer.source == relation.target
                                    && peer.target == relation.source
                            })
                    })
            })
            && self.displayed.windows(2).all(|pair| pair[0] < pair[1])
            && self.displayed.iter().all(|&index| {
                self.relations.get(index).is_some_and(|relation| {
                    relation.kind == RelationKind::Dependency
                        && relation.reciprocal.is_none_or(|other| index < other)
                })
            })
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Family {
    Minecraft,
    Bungee,
    Velocity,
}

fn family(platform: PluginPlatform) -> Family {
    match platform {
        PluginPlatform::Bukkit | PluginPlatform::Paper => Family::Minecraft,
        PluginPlatform::Bungee => Family::Bungee,
        PluginPlatform::Velocity => Family::Velocity,
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Policy {
    Paper,
    PaperLegacy,
    Exact(PluginPlatform),
    Unknown,
}

fn policy(core: &CoreDetection) -> Policy {
    let CoreDetection::Detected { core } = core else {
        return Policy::Unknown;
    };
    match core.kind {
        ServerCoreKind::Paper
        | ServerCoreKind::Purpur
        | ServerCoreKind::Leaf
        | ServerCoreKind::Folia => Policy::Paper,
        // Один лаунчер Paperclip не подтверждает, какой загрузчик и
        // дистрибутив находятся внутри. Показываем декларации, но не
        // делаем выводов о фактической загрузке или отсутствии поставщика.
        ServerCoreKind::Paperclip => Policy::Unknown,
        ServerCoreKind::Spigot | ServerCoreKind::CraftBukkit => {
            Policy::Exact(PluginPlatform::Bukkit)
        }
        ServerCoreKind::BungeeCord | ServerCoreKind::Waterfall => {
            Policy::Exact(PluginPlatform::Bungee)
        }
        ServerCoreKind::Velocity => Policy::Exact(PluginPlatform::Velocity),
        _ => Policy::Unknown,
    }
}

fn lookup_name(platform: PluginPlatform, name: &str) -> String {
    // Bukkit PluginDescriptionFile нормализует как основное имя, так и
    // списки depend/softdepend/loadbefore/provides; Paper использует свои ID.
    if platform == PluginPlatform::Bukkit {
        name.replace(' ', "_")
    } else {
        name.to_owned()
    }
}

fn identity(manifest: &PluginManifest) -> String {
    match manifest.platform {
        PluginPlatform::Bukkit | PluginPlatform::Paper => {
            lookup_name(manifest.platform, &manifest.name)
        }
        PluginPlatform::Velocity => manifest.id.as_deref().unwrap_or(&manifest.name).to_owned(),
        PluginPlatform::Bungee => manifest.name.clone(),
    }
}

struct Entry<'a> {
    jar: &'a crate::projects::PluginJar,
    name: String,
    manifests: Vec<&'a PluginManifest>,
}

fn entries(artifacts: &BuildArtifacts, policy: Policy) -> Vec<Entry<'_>> {
    let mut entries = Vec::new();
    for jar in artifacts.plugins() {
        let selected = match policy {
            Policy::Paper | Policy::PaperLegacy => Some(
                if jar
                    .manifests
                    .iter()
                    .any(|m| m.platform == PluginPlatform::Paper)
                {
                    PluginPlatform::Paper
                } else {
                    PluginPlatform::Bukkit
                },
            ),
            Policy::Exact(platform) => Some(platform),
            Policy::Unknown => None,
        };
        let mut names: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for manifest in jar
            .manifests
            .iter()
            .filter(|m| selected.is_none_or(|p| p == m.platform))
        {
            names
                .entry((family(manifest.platform), identity(manifest)))
                .or_default()
                .push(manifest);
        }
        for ((_, name), mut manifests) in names {
            manifests.sort_unstable_by_key(|m| m.platform);
            entries.push(Entry {
                jar,
                name,
                manifests,
            });
        }
    }
    entries.sort_by(|a, b| {
        (
            family(a.manifests[0].platform),
            &a.name,
            &a.jar.relative_path,
        )
            .cmp(&(
                family(b.manifests[0].platform),
                &b.name,
                &b.jar.relative_path,
            ))
    });
    entries
}

fn node(entry: &Entry<'_>) -> GraphNode {
    let mut versions: Vec<_> = entry
        .manifests
        .iter()
        .filter_map(|m| m.version.as_ref())
        .collect();
    versions.sort_unstable();
    versions.dedup();
    let mut aliases = vec![entry.name.clone()];
    for manifest in &entry.manifests {
        aliases.extend(
            manifest
                .provides
                .iter()
                .map(|name| lookup_name(manifest.platform, name)),
        );
        if let Some(id) = &manifest.id {
            aliases.push(id.clone());
        }
    }
    aliases.sort_unstable();
    aliases.dedup();
    let mut platforms: Vec<_> = entry.manifests.iter().map(|m| m.platform).collect();
    platforms.dedup();
    GraphNode {
        name: entry.manifests[0].name.clone(),
        version: (versions.len() == 1).then(|| versions[0].clone()),
        status: if entry.jar.file_state == PluginFileState::Jar {
            NodeStatus::Present
        } else {
            NodeStatus::Disabled
        },
        aliases,
        jar: Some(entry.jar.relative_path.clone()),
        platforms,
        candidates: Vec::new(),
        bootstrapper: entry
            .manifests
            .iter()
            .any(|m| m.platform == PluginPlatform::Paper && m.bootstrapper.is_some()),
    }
}

pub fn build_graph<F: Fn() -> bool>(
    artifacts: &BuildArtifacts,
    cancelled: F,
) -> Result<DependencyGraph, GraphError> {
    build(artifacts, policy(artifacts.core()), true, cancelled)
}

fn build<F: Fn() -> bool>(
    artifacts: &BuildArtifacts,
    policy: Policy,
    reduce: bool,
    cancelled: F,
) -> Result<DependencyGraph, GraphError> {
    if cancelled() {
        return Err(GraphError::Cancelled);
    }
    let entries = entries(artifacts, policy);
    let mut graph = DependencyGraph {
        nodes: entries.iter().map(node).collect(),
        self_provided: BTreeMap::new(),
        relations: Vec::new(),
        displayed: Vec::new(),
        complete: artifacts.plugins_complete(),
        runtime_known: policy != Policy::Unknown,
        paper_loader: matches!(policy, Policy::Paper | Policy::PaperLegacy),
        legacy_paper: policy == Policy::PaperLegacy,
    };
    if graph.nodes.len() > MAX_NODES {
        return Err(GraphError::TooLarge);
    }
    let mut providers: BTreeMap<(Family, String), Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        for alias in &graph.nodes[index].aliases {
            providers
                .entry((family(entry.manifests[0].platform), alias.clone()))
                .or_default()
                .push(index);
        }
    }
    // В известном Bukkit/Paper основное имя активного плагина приоритетнее provides.
    // Дубликаты основного имени не разрешаем произвольно. У неизвестного загрузчика
    // при конфликте сохраняем всех кандидатов вместо предположения о приоритете.
    if policy != Policy::Unknown {
        for ((family, name), ids) in &mut providers {
            if *family != Family::Minecraft || ids.len() <= 1 {
                continue;
            }
            let canonical = |id: usize| {
                entries[id].name == *name && graph.nodes[id].status == NodeStatus::Present
            };
            if ids.iter().copied().any(canonical) {
                ids.retain(|&id| canonical(id));
            }
        }
    }
    let mut unresolved: BTreeMap<(Family, String), usize> = BTreeMap::new();
    let mut declarations: BTreeMap<(usize, usize), Vec<Declaration>> = BTreeMap::new();
    let mut count = 0;
    for (source, entry) in entries.iter().enumerate() {
        if cancelled() {
            return Err(GraphError::Cancelled);
        }
        for manifest in &entry.manifests {
            let mut dependencies: Vec<_> = manifest.dependencies.iter().collect();
            dependencies.sort_unstable();
            for dep in dependencies {
                count += 1;
                if count > MAX_DECLARATIONS {
                    return Err(GraphError::TooLarge);
                }
                let key = (
                    family(manifest.platform),
                    lookup_name(manifest.platform, &dep.name),
                );
                let candidates = providers.get(&key).map_or(&[][..], Vec::as_slice);
                let mut present = candidates
                    .iter()
                    .copied()
                    .filter(|&id| graph.nodes[id].status == NodeStatus::Present);
                let first = present.next();
                let unique = match (first, present.next()) {
                    (Some(id), None) => Some(id),
                    (None, None) if candidates.len() == 1 => Some(candidates[0]),
                    _ => None,
                };
                let declaration = Declaration {
                    platform: manifest.platform,
                    dependency: dep.clone(),
                };
                if unique == Some(source)
                    && declaration.is_bukkit_softdepend()
                    && key.1 != entry.name
                    && manifest
                        .provides
                        .iter()
                        .any(|alias| lookup_name(manifest.platform, alias) == key.1)
                {
                    graph
                        .self_provided
                        .entry(source)
                        .or_default()
                        .push(declaration);
                    continue;
                }
                let target = if let Some(id) = unique {
                    id
                } else if let Some(&id) = unresolved.get(&key) {
                    let platforms = &mut graph.nodes[id].platforms;
                    if !platforms.contains(&manifest.platform) {
                        platforms.push(manifest.platform);
                        platforms.sort_unstable();
                    }
                    id
                } else {
                    if graph.nodes.len() == MAX_NODES {
                        return Err(GraphError::TooLarge);
                    }
                    let id = graph.nodes.len();
                    let status = if !candidates.is_empty() {
                        NodeStatus::Ambiguous
                    } else if graph.complete && graph.runtime_known {
                        NodeStatus::Missing
                    } else {
                        NodeStatus::Unknown
                    };
                    graph.nodes.push(GraphNode {
                        name: key.1.clone(),
                        version: None,
                        status,
                        aliases: Vec::new(),
                        jar: None,
                        platforms: vec![manifest.platform],
                        candidates: candidates.to_vec(),
                        bootstrapper: false,
                    });
                    unresolved.insert(key, id);
                    id
                };
                declarations
                    .entry((source, target))
                    .or_default()
                    .push(declaration);
            }
        }
    }
    for declarations in graph.self_provided.values_mut() {
        declarations.sort_unstable();
        declarations.dedup();
    }
    graph.relations = declarations
        .into_iter()
        .map(|((source, target), mut declarations)| {
            declarations.sort_unstable();
            let strength = declarations
                .iter()
                .map(Declaration::strength)
                .max()
                .expect("nonempty");
            GraphRelation {
                source,
                target,
                strength,
                kind: if strength == Strength::OrderOnly {
                    RelationKind::LoadBefore
                } else {
                    RelationKind::Dependency
                },
                declarations,
                cyclic: false,
                cycle_phases: Vec::new(),
                optional_order_cycle_phases: Vec::new(),
                hard_presence_cycle: false,
                reciprocal: None,
            }
        })
        .collect();
    if reduce {
        reduction::analyse(&mut graph, &cancelled)?;
    } else {
        reduction::cycles(&mut graph, &cancelled)?;
    }
    if !graph.valid() {
        return Err(GraphError::InvalidInput);
    }
    Ok(graph)
}

/// Учитываем содержимое дескрипторов, состояние файлов и режим выбора
/// платформы; путь кодируем без потери байт. Порядок обхода JAR не влияет.
pub fn graph_signature(artifacts: &BuildArtifacts) -> GraphSignature {
    let mut hasher = Sha256::new();
    let mut chunk = |bytes: &[u8]| {
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    chunk(b"msstudio-plugin-graph-13-alias");
    chunk(&[u8::from(artifacts.plugins_complete())]);
    chunk(&serde_json::to_vec(artifacts.core()).expect("validated core metadata"));
    let mut jars: Vec<_> = artifacts.plugins().iter().collect();
    jars.sort_unstable_by(|a, b| a.relative_path.cmp(&b.relative_path));
    for jar in jars {
        chunk(jar.relative_path.as_os_str().as_encoded_bytes());
        chunk(&[u8::from(jar.file_state == PluginFileState::DisabledSuffix)]);
        let mut manifests: Vec<_> = jar.manifests.iter().collect();
        manifests.sort_unstable_by_key(|m| m.platform);
        for m in manifests {
            let mut deps: Vec<_> = m.dependencies.iter().collect();
            deps.sort_unstable();
            let mut aliases: Vec<_> = m.provides.iter().collect();
            aliases.sort_unstable();
            chunk(
                &serde_json::to_vec(&(
                    m.platform,
                    &m.name,
                    &m.id,
                    &m.version,
                    &m.bootstrapper,
                    aliases,
                    deps,
                ))
                .expect("validated manifest metadata"),
            );
        }
        chunk(b"");
    }
    GraphSignature(hasher.finalize().into())
}

/// Предстартовый отчёт использует тот же индекс, но не раскладывает доску,
/// не сокращает связи и не читает/записывает её кэш.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PluginIssueReport {
    pub signature: GraphSignature,
    pub issues: Vec<LaunchIssue>,
    pub complete: bool,
    pub runtime_known: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchIssue {
    pub kind: GraphIssueKind,
    pub source: String,
    pub target: String,
    pub source_jar: Option<PathBuf>,
    pub target_jar: Option<PathBuf>,
    pub phase: Option<PluginLoadPhase>,
    pub declarations: Vec<Declaration>,
}

pub fn plugin_launch_issues<F: Fn() -> bool>(
    artifacts: &BuildArtifacts,
    legacy_paper: bool,
    cancelled: F,
) -> Result<PluginIssueReport, GraphError> {
    let mut policy = policy(artifacts.core());
    if legacy_paper && policy == Policy::Paper {
        policy = Policy::PaperLegacy;
    }
    let graph = build(artifacts, policy, false, &cancelled)?;
    let mut hash = Sha256::new();
    hash.update(graph_signature(artifacts).0);
    hash.update([u8::from(legacy_paper)]);
    let signature = GraphSignature(hash.finalize().into());
    let mut issues = Vec::new();
    for issue in graph.issues() {
        if cancelled() {
            return Err(GraphError::Cancelled);
        }
        let relation = &graph.relations[issue.relations[0]];
        let source = &graph.nodes[relation.source];
        let target = &graph.nodes[relation.target];
        issues.push(LaunchIssue {
            kind: issue.kind,
            source: source.name.clone(),
            target: target.name.clone(),
            source_jar: source.jar.clone(),
            target_jar: target.jar.clone(),
            phase: issue.phase,
            declarations: issue
                .relations
                .iter()
                .flat_map(|&index| graph.relations[index].declarations.iter().cloned())
                .collect(),
        });
    }
    Ok(PluginIssueReport {
        signature,
        issues,
        complete: graph.complete,
        runtime_known: graph.runtime_known,
    })
}

mod native_path {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::{Path, PathBuf};

    #[derive(Serialize)]
    struct Ref<'a>(#[serde(serialize_with = "crate::projects::stored_path::serialize")] &'a Path);
    #[derive(Deserialize)]
    struct Owned(#[serde(deserialize_with = "crate::projects::stored_path::deserialize")] PathBuf);

    pub(super) fn serialize<S: Serializer>(
        value: &Option<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.as_deref().map(Ref).serialize(serializer)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<PathBuf>, D::Error> {
        Ok(Option::<Owned>::deserialize(deserializer)?.map(|p| p.0))
    }
}
