use super::*;
use crate::projects::{
    CoreDetection, CoreEvidence, PluginDependency, PluginFileState, PluginJar, PluginLoadOrder,
    PluginLoadPhase, PluginManifest, PluginPlatform, ServerCore, ServerCoreKind, WatchScope,
};
use std::fs;

fn manifest(name: &str, platform: PluginPlatform, deps: Vec<PluginDependency>) -> PluginManifest {
    PluginManifest {
        platform,
        name: name.into(),
        main_class: "fixture.Plugin".into(),
        id: (platform == PluginPlatform::Velocity).then(|| name.to_owned()),
        version: Some("1".into()),
        api_version: None,
        description: None,
        website: None,
        bootstrapper: (platform == PluginPlatform::Paper).then(|| "fixture.Bootstrap".to_owned()),
        loader: None,
        authors: Vec::new(),
        provides: Vec::new(),
        dependencies: deps,
    }
}
fn jar(name: &str, deps: &[(&str, bool)]) -> PluginJar {
    PluginJar {
        relative_path: format!("plugins/{name}.jar").into(),
        file_state: PluginFileState::Jar,
        manifests: vec![manifest(
            name,
            PluginPlatform::Bukkit,
            deps.iter()
                .map(|&(name, required)| PluginDependency {
                    name: name.into(),
                    required: Some(required),
                    phase: None,
                    load: Some(PluginLoadOrder::Before),
                    join_classpath: None,
                })
                .collect(),
        )],
    }
}
fn artifacts(kind: ServerCoreKind, jars: Vec<PluginJar>, complete: bool) -> BuildArtifacts {
    BuildArtifacts::fixture(
        CoreDetection::Detected {
            core: ServerCore {
                kind,
                evidence: CoreEvidence::Launcher,
                jar: "server.jar".into(),
                minecraft_version: None,
                implementation_version: None,
                build_number: None,
                git_commit: None,
                protocol_version: None,
                minecraft_java_version: None,
            },
        },
        jars,
        complete,
    )
}
fn relation(graph: &DependencyGraph, source: &str, target: &str) -> usize {
    graph
        .relations
        .iter()
        .position(|r| graph.nodes[r.source].name == source && graph.nodes[r.target].name == target)
        .unwrap()
}
fn visible(graph: &DependencyGraph, source: &str, target: &str) -> bool {
    graph.displayed.contains(&relation(graph, source, target))
}
fn build(jars: Vec<PluginJar>) -> DependencyGraph {
    build_graph(&artifacts(ServerCoreKind::Spigot, jars, true), || false).unwrap()
}

#[test]
fn reduction_never_removes_hard_using_soft_witness_and_stays_deterministic() {
    let jars = vec![
        jar("A", &[("B", true), ("C", true), ("D", false)]),
        jar("B", &[("C", false), ("D", true)]),
        jar("C", &[]),
        jar("D", &[]),
    ];
    let graph = build(jars.clone());
    assert!(visible(&graph, "A", "C"));
    assert!(!visible(&graph, "A", "D"));
    assert!(visible(&graph, "A", "B") && visible(&graph, "B", "D"));
    assert_eq!(graph.relations.len(), 5);
    let mut reversed = jars;
    reversed.reverse();
    reversed.last_mut().unwrap().manifests[0]
        .dependencies
        .reverse();
    assert_eq!(graph, build(reversed));
    let hard = build(vec![
        jar("A", &[("B", true), ("C", true)]),
        jar("B", &[("C", true)]),
        jar("C", &[]),
    ]);
    assert!(!visible(&hard, "A", "C"));
}

#[test]
fn launcher_only_paperclip_does_not_certify_loader_or_missing_dependencies() {
    let a = artifacts(
        ServerCoreKind::Paperclip,
        vec![
            jar("A", &[("B", true), ("Absent", true)]),
            jar("B", &[("A", true)]),
        ],
        true,
    );
    let graph = build_graph(&a, || false).unwrap();
    assert!(!graph.runtime_known && graph.complete);
    assert_eq!(graph.displayed.len(), 3);
    assert!(
        graph
            .relations
            .iter()
            .all(|relation| !relation.cyclic && relation.reciprocal.is_none())
    );
    let missing = graph.relations[relation(&graph, "A", "Absent")].target;
    assert_eq!(graph.nodes[missing].status, NodeStatus::Unknown);
    assert!(graph.issues().is_empty());
    let launch = plugin_launch_issues(&a, false, || false).unwrap();
    assert!(!launch.runtime_known && launch.issues.is_empty());
}

#[test]
fn reciprocal_hard_cycle_is_one_route_soft_and_longer_cycles_are_not_collapsed() {
    let graph = build(vec![
        jar("A", &[("B", true)]),
        jar("B", &[("A", true)]),
        jar("C", &[("D", false)]),
        jar("D", &[("C", false)]),
        jar("E", &[("F", true)]),
        jar("F", &[("G", true)]),
        jar("G", &[("E", true)]),
    ]);
    let a = relation(&graph, "A", "B");
    let b = relation(&graph, "B", "A");
    assert_eq!(graph.relations[a].reciprocal, Some(b));
    assert_eq!(graph.relations[b].reciprocal, Some(a));
    assert_eq!(
        graph
            .displayed
            .iter()
            .filter(|&&id| id == a || id == b)
            .count(),
        1
    );
    assert!(!graph.relations[relation(&graph, "C", "D")].cyclic);
    assert!(visible(&graph, "C", "D") && visible(&graph, "D", "C"));
    for (from, to) in [("E", "F"), ("F", "G"), ("G", "E")] {
        let r = &graph.relations[relation(&graph, from, to)];
        assert!(r.cyclic && r.reciprocal.is_none() && visible(&graph, from, to));
    }
}

#[test]
fn exact_aliases_and_disabled_duplicates_never_invent_missing_dependencies() {
    let mut a = jar(
        "A",
        &[
            ("Alias", true),
            ("alias", true),
            ("Unavailable", true),
            ("Duplicate", true),
            ("Unseen", true),
        ],
    );
    let mut order = PluginDependency {
        name: "Alias".into(),
        required: Some(false),
        phase: None,
        load: Some(PluginLoadOrder::After),
        join_classpath: None,
    };
    a.manifests[0].dependencies.push(order.clone());
    order.name = "OrderOnly".to_owned();
    a.manifests[0].dependencies.push(order);
    let mut provider = jar("Provider", &[]);
    provider.manifests[0].provides = vec!["Alias".into(), "Duplicate".into()];
    let mut other = jar("Other", &[]);
    other.manifests[0].provides = vec!["Duplicate".into()];
    let mut disabled = jar("Unavailable", &[]);
    disabled.file_state = PluginFileState::DisabledSuffix;
    disabled.relative_path = "plugins/Unavailable.jar.disabled".into();
    let jars = vec![a, provider, other, disabled];
    let graph = build(jars.clone());
    let get = |name| graph.nodes.iter().find(|node| node.name == name).unwrap();
    assert_eq!(get("alias").status, NodeStatus::Missing);
    assert_eq!(get("Unavailable").status, NodeStatus::Disabled);
    assert_eq!(get("Duplicate").status, NodeStatus::Ambiguous);
    assert_eq!(get("Duplicate").candidates.len(), 2);
    let combined = &graph.relations[relation(&graph, "A", "Provider")];
    assert_eq!(combined.strength, Strength::Hard);
    assert_eq!(combined.declarations.len(), 2);
    assert!(!visible(&graph, "A", "OrderOnly"));
    assert_eq!(
        graph.relations[relation(&graph, "A", "OrderOnly")].strength,
        Strength::OrderOnly
    );
    let incomplete =
        build_graph(&artifacts(ServerCoreKind::Spigot, jars, false), || false).unwrap();
    assert_eq!(
        incomplete
            .nodes
            .iter()
            .find(|n| n.name == "Unseen")
            .unwrap()
            .status,
        NodeStatus::Unknown
    );
    assert!(!incomplete.issues().iter().any(|issue| matches!(
        issue.kind,
        GraphIssueKind::MissingRequired | GraphIssueKind::DisabledRequired
    )));
}

fn paper(name: &str, deps: Vec<PluginDependency>) -> PluginJar {
    PluginJar {
        relative_path: format!("plugins/{name}.jar").into(),
        file_state: PluginFileState::Jar,
        manifests: vec![manifest(name, PluginPlatform::Paper, deps)],
    }
}
fn pd(name: &str, phase: PluginLoadPhase, load: PluginLoadOrder) -> PluginDependency {
    PluginDependency {
        name: name.into(),
        required: None,
        phase: Some(phase),
        load: Some(load),
        join_classpath: None,
    }
}

#[test]
fn paper_selects_real_descriptor_preserves_phase_and_distinguishes_presence_from_order() {
    use PluginLoadOrder::{After, Before, Omit};
    use PluginLoadPhase::{Bootstrap, Server};
    let mut a = paper(
        "A",
        vec![pd("B", Bootstrap, Before), pd("C", Bootstrap, Before)],
    );
    a.manifests.push(manifest(
        "A",
        PluginPlatform::Bukkit,
        jar("A", &[("NotThePaperDep", true)])
            .manifests
            .remove(0)
            .dependencies,
    ));
    let graph = build_graph(
        &artifacts(
            ServerCoreKind::Paper,
            vec![
                a,
                paper("B", vec![pd("C", Server, Before)]),
                paper("C", vec![]),
                paper("X", vec![pd("Y", Server, Omit)]),
                paper("Y", vec![pd("X", Server, Omit)]),
                paper("M", vec![pd("N", Server, After)]),
                paper("N", vec![pd("M", Server, Before)]),
            ],
            true,
        ),
        || false,
    )
    .unwrap();
    assert!(!graph.nodes.iter().any(|n| n.name == "NotThePaperDep"));
    assert!(visible(&graph, "A", "C"));
    assert!(!graph.relations[relation(&graph, "X", "Y")].cyclic);
    assert!(graph.relations[relation(&graph, "X", "Y")].hard_presence_cycle);
    let x = relation(&graph, "X", "Y");
    let y = relation(&graph, "Y", "X");
    assert_eq!(graph.relations[x].reciprocal, Some(y));
    assert_eq!(
        graph
            .displayed
            .iter()
            .filter(|&&id| id == x || id == y)
            .count(),
        1
    );
    assert!(
        graph
            .issues()
            .iter()
            .any(|issue| issue.kind == GraphIssueKind::HardDependencyCycle
                && issue.relations.contains(&x))
    );

    assert!(!graph.relations[relation(&graph, "M", "N")].cyclic);
}

#[test]
fn modern_paper_optional_order_cycle_is_advisory_and_bukkit_names_normalize() {
    let optional = |name| PluginDependency {
        required: Some(false),
        ..pd(name, PluginLoadPhase::Server, PluginLoadOrder::Before)
    };
    let graph = build_graph(
        &artifacts(
            ServerCoreKind::Paper,
            vec![
                paper("A", vec![optional("B")]),
                paper("B", vec![optional("A")]),
            ],
            true,
        ),
        || false,
    )
    .unwrap();
    let a = relation(&graph, "A", "B");
    assert!(!graph.relations[a].cyclic);
    assert!(graph.relations[a].reciprocal.is_none());
    assert!(
        graph
            .issues()
            .iter()
            .any(|issue| issue.kind == GraphIssueKind::PaperOptionalOrderCycle)
    );
    let mut provider = jar("Foo Bar", &[]);
    provider.manifests[0].provides.push("Other Name".into());
    let graph = build(vec![
        provider,
        jar("C", &[("Foo Bar", true), ("Other Name", true)]),
    ]);
    assert!(
        graph
            .nodes
            .iter()
            .all(|node| node.status == NodeStatus::Present)
    );
    assert_eq!(
        graph.relations[relation(&graph, "C", "Foo Bar")]
            .declarations
            .len(),
        2
    );
}

#[test]
fn legacy_paper_keeps_paper_descriptor_and_checks_loader_hard_classpath_only() {
    let mut non_classpath = pd(
        "IgnoredInLegacy",
        PluginLoadPhase::Server,
        PluginLoadOrder::Before,
    );
    non_classpath.join_classpath = Some(false);
    let mut a = paper(
        "A",
        vec![
            non_classpath,
            pd("Required", PluginLoadPhase::Server, PluginLoadOrder::Omit),
        ],
    );
    a.manifests.push(manifest(
        "A",
        PluginPlatform::Bukkit,
        jar("A", &[("WrongDescriptor", true)])
            .manifests
            .remove(0)
            .dependencies,
    ));
    let artifact = artifacts(ServerCoreKind::Paper, vec![a], true);
    let modern = plugin_launch_issues(&artifact, false, || false).unwrap();
    let legacy = plugin_launch_issues(&artifact, true, || false).unwrap();
    assert!(
        modern
            .issues
            .iter()
            .any(|issue| issue.target == "IgnoredInLegacy")
    );
    assert!(legacy.issues.iter().any(|issue| issue.target == "Required"));
    assert!(
        legacy
            .issues
            .iter()
            .all(|issue| issue.target != "WrongDescriptor" && issue.target != "IgnoredInLegacy")
    );
    assert_ne!(modern.signature, legacy.signature);
}

#[test]
fn fingerprint_changes_on_actual_inputs_but_not_jar_or_declaration_order() {
    let mut jars = vec![jar("A", &[("B", true), ("C", false)]), jar("B", &[])];
    let signature = |jars: Vec<PluginJar>, complete| {
        graph_signature(&artifacts(ServerCoreKind::Paper, jars, complete))
    };
    let base = signature(jars.clone(), true);
    jars.reverse();
    jars[1].manifests[0].dependencies.reverse();
    assert_eq!(signature(jars.clone(), true), base);
    assert_ne!(signature(jars.clone(), false), base);
    jars[0].file_state = PluginFileState::DisabledSuffix;
    assert_ne!(signature(jars.clone(), true), base);
    let a = graph_signature(&artifacts(ServerCoreKind::Spigot, jars.clone(), true));
    assert_ne!(signature(jars.clone(), true), a);
    jars[1].manifests[0].provides.push("Alias".into());
    assert_ne!(signature(jars, true), base);
}

#[test]
fn persistent_cache_hits_without_rewrite_and_never_uses_stale_scope_or_corrupt_record() {
    let area = tempfile::tempdir().unwrap();
    let storage = area.path().join("metadata");
    let root = area.path().join("server");
    fs::create_dir(&root).unwrap();
    let repo = ProjectRepository::new(storage.clone());
    let project = repo.create("Fixture").unwrap();
    let project = repo.add_root(&project.id(), "Server", &root).unwrap();
    let scope = WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    };
    let artifact = artifacts(
        ServerCoreKind::Spigot,
        vec![jar("A", &[("B", true)]), jar("B", &[])],
        true,
    );
    let cancel = AtomicBool::new(false);
    let first = repo.plugin_graph_board(&scope, &artifact, &cancel).unwrap();
    assert!(!first.cache_hit && first.layout.is_ok());
    let file = storage.join("plugin-graph.json");
    let bytes = fs::read(&file).unwrap();
    let second = repo.plugin_graph_board(&scope, &artifact, &cancel).unwrap();
    assert!(second.cache_hit);
    assert_eq!(second.graph, first.graph);
    assert_eq!(second.layout, first.layout);
    assert_eq!(fs::read(&file).unwrap(), bytes);
    let changed = artifacts(
        ServerCoreKind::Spigot,
        vec![jar("A", &[("B", false)]), jar("B", &[])],
        true,
    );
    assert!(
        !repo
            .plugin_graph_board(&scope, &changed, &cancel)
            .unwrap()
            .cache_hit
    );
    fs::write(&file, b"{broken json").unwrap();
    assert!(
        !repo
            .plugin_graph_board(&scope, &artifact, &cancel)
            .unwrap()
            .cache_hit
    );
    assert!(
        repo.plugin_graph_board(&scope, &artifact, &cancel)
            .unwrap()
            .cache_hit
    );
    let future = br#"{"version":1234,"future":[]}"#;
    fs::write(&file, future).unwrap();
    assert!(
        !repo
            .plugin_graph_board(&scope, &artifact, &cancel)
            .unwrap()
            .cache_hit
    );
    assert_eq!(fs::read(&file).unwrap(), future);
    cancel.store(true, Ordering::Relaxed);
    assert!(matches!(
        repo.plugin_graph_board(&scope, &artifact, &cancel),
        Err(GraphError::Cancelled)
    ));
}

#[test]
fn cache_is_bounded_and_linked_file_is_not_followed() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    let cancel = || false;
    for i in 0..12 {
        let a = artifacts(
            ServerCoreKind::Spigot,
            vec![jar(&format!("A{i}"), &[])],
            true,
        );
        let board = prepare_board(root, &a, cancel).unwrap();
        cache::store(
            root,
            board.signature,
            &board.graph,
            &board.layout.unwrap(),
            cancel,
        );
    }
    let file = root.join("plugin-graph.json");
    let content = fs::read(&file).unwrap();
    assert!(content.len() < 4 * 1024 * 1024);
    let value: serde_json::Value = serde_json::from_slice(&content).unwrap();
    assert_eq!(value["records"].as_array().unwrap().len(), 8);
    fs::write(&file, vec![b'x'; 4 * 1024 * 1024 + 1]).unwrap();
    let a = artifacts(ServerCoreKind::Spigot, vec![jar("X", &[])], true);
    assert!(!prepare_board(root, &a, cancel).unwrap().cache_hit);
    #[cfg(unix)]
    {
        let external = root.join("external.json");
        fs::remove_file(&file).unwrap();
        fs::write(&external, b"do not replace").unwrap();
        std::os::unix::fs::symlink(&external, &file).unwrap();
        let board = prepare_board(root, &a, cancel).unwrap();
        cache::store(
            root,
            board.signature,
            &board.graph,
            &board.layout.unwrap(),
            cancel,
        );
        assert!(
            fs::symlink_metadata(&file)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(external).unwrap(), b"do not replace");
    }
}

#[test]
fn focused_board_follows_outgoing_chain_but_keeps_direct_context() {
    let board = GraphBoard {
        signature: GraphSignature([0; 32]),
        graph: build(vec![
            jar("A", &[("B", true), ("D", true)]),
            jar("B", &[("C", false)]),
            jar("C", &[]),
            jar("D", &[]),
            jar("X", &[("A", true), ("Z", true)]),
            jar("Z", &[]),
        ]),
        layout: Err(LayoutError::TooLarge),
        cache_hit: false,
    };
    let id = |name| {
        board
            .graph
            .nodes
            .iter()
            .position(|node| node.name == name)
            .unwrap()
    };
    let focus = board.focus(id("A"), || false).unwrap();
    assert!(!focus.direct_only);
    assert_eq!(focus.nodes.len(), 5);
    assert_eq!(focus.relations.len(), 4);
    assert_eq!(focus.trace.level(id("A")), Some(0.));
    assert_eq!(focus.trace.level(id("B")), Some(0.5));
    assert_eq!(focus.trace.level(id("C")), Some(1.));
    assert_eq!(focus.trace.level(id("D")), Some(1.));
    assert!(focus.trace.level(id("X")).is_none());
    assert!(!focus.nodes.contains(&id("Z")));
    assert!(matches!(
        board.focus(0, || true),
        Err(LayoutError::Cancelled)
    ));
}

#[test]
fn oversized_dependency_chain_falls_back_to_direct_without_a_false_leaf() {
    let jars = (0..770)
        .map(|i| {
            let name = format!("P{i:03}");
            if i == 769 {
                jar(&name, &[])
            } else {
                jar(&name, &[(&format!("P{:03}", i + 1), true)])
            }
        })
        .collect();
    let board = GraphBoard {
        signature: GraphSignature([0; 32]),
        graph: build(jars),
        layout: Err(LayoutError::TooLarge),
        cache_hit: false,
    };
    let focus = board.focus(0, || false).unwrap();
    assert!(focus.direct_only);
    assert_eq!(focus.nodes, [0, 1]);
    assert_eq!(focus.relations.len(), 1);
    assert!((0.0..1.0).contains(&focus.trace.level(1).unwrap()));
    assert_eq!(focus.trace.level(769), Some(1.));
    let chain = board.dependency_chain(0, || false).unwrap();
    assert!(chain.direct_only);
    assert_eq!(chain.nodes, [0, 1]);
    assert_eq!(chain.relations.len(), 1);
    assert_eq!(chain.trace.level(1), focus.trace.level(1));
    assert_eq!(chain.trace.level(769), Some(1.));
}

fn laid_out_board(graph: DependencyGraph) -> GraphBoard {
    let layout = layout::layout(graph.nodes.len(), &graph.layout_edges(), || false);
    GraphBoard {
        signature: GraphSignature([0; 32]),
        graph,
        layout,
        cache_hit: false,
    }
}

#[test]
fn overview_keeps_real_jars_and_required_problems_without_optional_placeholders() {
    let mut unavailable = jar("Unavailable", &[]);
    unavailable.file_state = PluginFileState::DisabledSuffix;
    unavailable.relative_path = "plugins/Unavailable.jar.disabled".into();
    let mut p = jar("Provider", &[]);
    p.manifests[0].provides.push("Duplicate".into());
    let mut q = jar("Other", &[]);
    q.manifests[0].provides.push("Duplicate".into());
    let input = vec![
        jar(
            "A",
            &[
                ("B", true),
                ("C", true),
                ("Optional", false),
                ("OptionalAbsent", false),
                ("RequiredAbsent", true),
                ("Unavailable", true),
                ("Duplicate", true),
            ],
        ),
        jar("B", &[("C", true)]),
        jar("C", &[]),
        jar("Optional", &[]),
        jar("Isolated", &[]),
        unavailable,
        p,
        q,
    ];
    let board = laid_out_board(build(input.clone()));
    let g = board.graph.clone();
    let id = |name| g.nodes.iter().position(|node| node.name == name).unwrap();
    let required = board.overview(OverviewMode::Required, || false).unwrap();
    let installed = board.overview(OverviewMode::Installed, || false).unwrap();
    let full = board.overview(OverviewMode::All, || false).unwrap();
    assert_eq!(full.nodes.len(), g.nodes.len());
    assert_eq!(full.relations, g.displayed);
    assert_eq!(&full.layout, board.layout.as_ref().unwrap());
    assert!(
        g.nodes
            .iter()
            .enumerate()
            .all(|(i, node)| node.jar.is_none() || required.nodes.contains(&i))
    );
    for name in ["Isolated", "RequiredAbsent", "Unavailable", "Duplicate"] {
        assert!(required.nodes.contains(&id(name)), "{name}");
    }
    assert!(!required.nodes.contains(&id("OptionalAbsent")));
    assert!(!installed.nodes.contains(&id("OptionalAbsent")));
    let includes = |p: &GraphProjection, a, b| p.relations.contains(&relation(&g, a, b));
    assert!(includes(&required, "A", "B") && includes(&required, "B", "C"));
    assert!(!includes(&required, "A", "C")); // Свидетель обязательной связи остался.
    assert!(!includes(&required, "A", "Optional"));
    assert!(includes(&installed, "A", "Optional"));
    assert!(!includes(&installed, "A", "OptionalAbsent"));
    assert!(includes(&full, "A", "OptionalAbsent"));
    for projected in [&required, &installed, &full] {
        assert_eq!(projected.layout.cards.len(), projected.nodes.len());
        assert_eq!(projected.layout.routes.len(), projected.relations.len());
        let mapped: Vec<_> = projected
            .relations
            .iter()
            .map(|&i| {
                let r = &g.relations[i];
                LayoutEdge {
                    source: projected.nodes.binary_search(&r.source).unwrap(),
                    target: projected.nodes.binary_search(&r.target).unwrap(),
                }
            })
            .collect();
        assert!(projected.layout.validate(projected.nodes.len(), &mapped));
        assert!(projected.nodes.windows(2).all(|w| w[0] < w[1]));
        assert!(projected.relations.windows(2).all(|w| w[0] < w[1]));
    }
    assert_eq!(g, board.graph);
    assert!(matches!(
        board.overview(OverviewMode::Required, || true),
        Err(LayoutError::Cancelled)
    ));

    let unknown = laid_out_board(
        build_graph(&artifacts(ServerCoreKind::Spigot, input, false), || false).unwrap(),
    );
    let p = unknown.overview(OverviewMode::Required, || false).unwrap();
    let unknown_id = unknown
        .graph
        .nodes
        .iter()
        .position(|node| node.name == "RequiredAbsent")
        .unwrap();
    assert_eq!(unknown.graph.nodes[unknown_id].status, NodeStatus::Unknown);
    assert!(p.nodes.contains(&unknown_id));
}

#[test]
fn diagnosed_bootstrap_relation_is_not_lost_by_reduction_and_overview() {
    let boot = PluginLoadPhase::Bootstrap;
    let before = PluginLoadOrder::Before;
    let mut c = paper("C", vec![]);
    c.manifests[0].bootstrapper = None;
    let board = laid_out_board(
        build_graph(
            &artifacts(
                ServerCoreKind::Paper,
                vec![
                    paper("A", vec![pd("B", boot, before), pd("C", boot, before)]),
                    paper("B", vec![pd("C", boot, before)]),
                    c,
                ],
                true,
            ),
            || false,
        )
        .unwrap(),
    );
    let g = &board.graph;
    let direct = relation(g, "A", "C");
    let issue = g.issues().into_iter().find(|i| {
        i.kind == GraphIssueKind::MissingBootstrapProvider && i.relations.contains(&direct)
    });
    assert!(issue.is_some());
    // Транзитивный свидетель A→B→C не делает ошибку A→C безопасной.
    assert!(g.displayed.contains(&direct));
    for mode in [
        OverviewMode::Required,
        OverviewMode::Installed,
        OverviewMode::All,
    ] {
        let p = board.overview(mode, || false).unwrap();
        assert!(p.relations.contains(&direct));
    }
}

#[test]
fn optional_order_cycle_and_reciprocal_risk_remain_visible_in_required_overview() {
    let optional = |name| PluginDependency {
        required: Some(false),
        ..pd(name, PluginLoadPhase::Server, PluginLoadOrder::Before)
    };
    let required = |name| pd(name, PluginLoadPhase::Server, PluginLoadOrder::Before);
    let board = laid_out_board(
        build_graph(
            &artifacts(
                ServerCoreKind::Paper,
                vec![
                    paper("A", vec![optional("B")]),
                    paper("B", vec![optional("A")]),
                    paper("C", vec![required("D")]),
                    paper("D", vec![required("C")]),
                ],
                true,
            ),
            || false,
        )
        .unwrap(),
    );
    let g = &board.graph;
    let p = board.overview(OverviewMode::Required, || false).unwrap();
    assert!(p.relations.contains(&relation(g, "A", "B")));
    assert!(p.relations.contains(&relation(g, "B", "A")));
    let c = relation(g, "C", "D");
    let d = relation(g, "D", "C");
    assert_eq!(p.relations.iter().filter(|&&i| i == c || i == d).count(), 1);
    assert!(
        g.issues()
            .iter()
            .any(|i| i.kind == GraphIssueKind::PaperOptionalOrderCycle)
    );
}

#[test]
fn chain_contains_all_outgoing_dependencies_but_no_unrelated_incoming_edges() {
    let board = laid_out_board(build(vec![
        jar("A", &[("B", true), ("C", true), ("ShortAbsent", false)]),
        jar("B", &[("C", true)]),
        jar("C", &[("LongAbsent", false)]),
        jar("Incoming", &[("A", true), ("Other", true)]),
        jar("Other", &[]),
        jar("Isolated", &[]),
        jar("CycleA", &[("CycleB", true)]),
        jar("CycleB", &[("CycleA", true)]),
    ]));
    let g = &board.graph;
    let id = |name| g.nodes.iter().position(|n| n.name == name).unwrap();
    let chain = board.dependency_chain(id("A"), || false).unwrap();
    assert!(!chain.direct_only);
    assert_eq!(chain.nodes.len(), 5);
    assert_eq!(chain.relations.len(), 4);
    assert!(!chain.nodes.contains(&id("Incoming")) && !chain.nodes.contains(&id("Other")));
    assert_eq!(chain.trace.level(id("A")), Some(0.));
    assert_eq!(chain.trace.level(id("C")), Some(2. / 3.));
    assert_eq!(chain.trace.level(id("ShortAbsent")), Some(1.));
    assert_eq!(chain.trace.level(id("LongAbsent")), Some(1.));
    let cycle = board.dependency_chain(id("CycleB"), || false).unwrap();
    assert_eq!(cycle.nodes.len(), 2);
    assert_eq!(cycle.relations.len(), 1);
    assert_eq!(cycle.trace.level(id("CycleA")), Some(0.));
    let isolated = board.dependency_chain(id("Isolated"), || false).unwrap();
    assert_eq!(isolated.nodes, vec![id("Isolated")]);
    assert!(isolated.relations.is_empty());
    assert!(matches!(
        board.dependency_chain(id("A"), || true),
        Err(LayoutError::Cancelled)
    ));
}
