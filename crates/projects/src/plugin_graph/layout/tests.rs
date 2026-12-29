use super::*;

fn edge(source: usize, target: usize) -> LayoutEdge {
    LayoutEdge { source, target }
}

fn checked(nodes: usize, edges: &[LayoutEdge]) -> BoardLayout {
    let board = layout(nodes, edges, || false).expect("раскладка графа");
    assert_eq!(board.cards.len(), nodes);
    assert_eq!(board.routes.len(), edges.len());
    assert!(board.validate(nodes, edges), "{nodes} карточек, {edges:?}");
    board
}

#[test]
fn aligned_cards_have_a_straight_direct_dependency() {
    // Одинаковая высота двух карточек раньше создавала искусственную ступеньку
    // между независимо выбранными портами на соседних сторонах.
    let board = checked(2, &[edge(0, 1)]);
    let route = &board.routes[0].points;
    assert_eq!(route.len(), 2);
    assert_eq!(route[0].x, board.cards[0].right());
    assert_eq!(route[1].x, board.cards[1].x);
    assert_eq!(route[0].y, route[1].y);
    assert_eq!(crossing_count(&board), 0);
}

#[test]
fn selected_six_node_chain_has_no_unnecessary_end_steps() {
    // Обезличенный граф из двух коротких ветвей и общего узла.
    let edges = [
        edge(0, 2),
        edge(0, 4),
        edge(0, 5),
        edge(2, 1),
        edge(4, 3),
        edge(5, 4),
    ];
    let board = checked(6, &edges);
    assert_eq!(board.routes[1].points.len(), 2);
    assert_eq!(board.routes[4].points.len(), 2);
    assert_eq!(crossing_count(&board), 0);
}

#[test]
fn chain_fans_and_distinct_components() {
    let edges = [edge(0, 1), edge(1, 2), edge(0, 3), edge(4, 5), edge(4, 6)];
    let board = checked(13, &edges);
    assert!(board.cards[0].right() < board.cards[1].x);
    assert!(board.cards[1].right() < board.cards[2].x);
    assert_eq!(board.cards[1].x, board.cards[3].x);
    assert_eq!(checked(13, &edges), board, "раскладка воспроизводима");
    let empty = checked(0, &[]);
    assert_eq!(empty.bounds, WorldRect::default());
}

#[test]
fn strong_component_and_self_loop_have_one_card_each() {
    let edges = [edge(0, 1), edge(1, 2), edge(2, 0), edge(2, 3), edge(3, 3)];
    let board = checked(4, &edges);
    assert_eq!(board.cards[0].x, board.cards[1].x);
    assert_eq!(board.cards[1].x, board.cards[2].x);
    assert!(board.cards[2].right() < board.cards[3].x);
    assert!(board.routes[0].points.len() <= 6);
    let adjacent = &board.routes[3].points;
    assert_eq!(adjacent.len(), 2);
    assert_eq!(adjacent[0].x, board.cards[2].right());
    assert_eq!(adjacent[1].x, board.cards[3].x);
    assert_eq!(adjacent[0].y, adjacent[1].y);
    assert_eq!(board.routes[4].points.len(), 6);
}

#[test]
fn long_route_stays_outside_other_columns() {
    let edges = [edge(0, 1), edge(1, 2), edge(0, 2)];
    // Гарантированный исходный коридор проходит над чужой карточкой.
    let topology = layers::Topology::new(3, &edges);
    let fallback = build_layout(&topology, 3, &edges, &|| false, false).unwrap();
    let route = &fallback.routes[2].points;
    assert_eq!(route.len(), 6);
    assert!(route[2].y < fallback.cards[1].y && route[3].y < fallback.cards[1].y);
    // Оптимизатор вправе выбрать другой безопасный обход — его проверяет
    // тот же валидатор столкновений. Он не должен добавлять лишние повороты.
    let board = checked(3, &edges);
    assert!(board.routes[2].points.len() <= route.len());
}

fn crossing_count(board: &BoardLayout) -> usize {
    let mut count = 0;
    for route in &board.routes {
        for h in route.points.windows(2).filter(|p| p[0].y == p[1].y) {
            for other in board.routes.iter().filter(|other| other.edge != route.edge) {
                for v in other.points.windows(2).filter(|p| p[0].x == p[1].x) {
                    if h[0].x.min(h[1].x) < v[0].x
                        && h[0].x.max(h[1].x) > v[0].x
                        && v[0].y.min(v[1].y) < h[0].y
                        && v[0].y.max(v[1].y) > h[0].y
                    {
                        count += 1;
                    }
                }
            }
        }
    }
    count
}

#[test]
fn nonplanar_board_retains_every_route_with_clear_bridge_space() {
    let edges: Vec<_> = (0..3)
        .flat_map(|source| (3..6).map(move |target| edge(source, target)))
        .collect();
    let board = checked(6, &edges);
    assert!(crossing_count(&board) > 0);
    assert_eq!(board.routes.len(), 9);
}

#[test]
fn ordered_fans_do_not_create_avoidable_crossings_when_tracks_become_free() {
    for count in [7, 32, 128] {
        let incoming: Vec<_> = (1..=count).map(|id| edge(id, 0)).collect();
        let outgoing: Vec<_> = (1..=count).map(|id| edge(0, id)).collect();
        for edges in [incoming, outgoing] {
            let board = checked(count + 1, &edges);
            assert_eq!(crossing_count(&board), 0, "веер из {count} связей");
        }
    }
}

#[test]
fn dense_stars_and_large_chain_stay_within_bounds() {
    let fan: Vec<_> = (1..=128).map(|target| edge(0, target)).collect();
    let star = checked(129, &fan);
    assert!(star.cards[0].height > star.cards[1].height);
    let chain: Vec<_> = (1..MAX_NODES)
        .map(|target| edge(target - 1, target))
        .collect();
    checked(MAX_NODES, &chain);

    let dense: Vec<_> = (0..64)
        .flat_map(|source| (64..128).map(move |target| edge(source, target)))
        .collect();
    checked(128, &dense);
}

#[test]
fn generated_varied_layers_and_cycles_satisfy_all_geometry_invariants() {
    let mut state = 0xabc_def_u64;
    for case in 0..96 {
        let count = 4 + case % 29;
        let mut edges = Vec::new();
        for source in 0..count {
            for target in 0..count {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                if state >> 60 < 2 && (case % 2 != 0 || source < target) {
                    edges.push(edge(source, target));
                }
            }
        }
        let topology = layers::Topology::new(count, &edges);
        let optimized = build_layout(&topology, count, &edges, &|| false, true).unwrap();
        assert!(
            optimized.validate(count, &edges),
            "недопустимый сокращённый путь в графе {case}: {edges:?}"
        );
        checked(count, &edges);
    }
}

#[test]
fn cached_geometry_cannot_replace_routes_or_overlap_cards() {
    let edges = [edge(0, 1), edge(0, 2), edge(1, 2)];
    let good = checked(3, &edges);
    let mut wrong = good.clone();
    wrong.cards[1] = wrong.cards[0];
    assert!(!wrong.validate(3, &edges));
    wrong = good.clone();
    wrong.routes.swap(0, 1);
    assert!(!wrong.validate(3, &edges));
    wrong = good.clone();
    wrong.routes[0].points[1].x = i32::MIN;
    assert!(!wrong.validate(3, &edges));
    wrong = good.clone();
    wrong.routes[1].points[2].y = good.cards[1].y + 3;
    wrong.routes[1].points[3].y = good.cards[1].y + 3;
    assert!(
        !wrong.validate(3, &edges),
        "кэш не может провести стрелку сквозь карточку"
    );
}

#[test]
fn layout_errors_are_bounded_and_cancelled_layout_is_not_published() {
    assert_eq!(
        layout(MAX_NODES + 1, &[], || false),
        Err(LayoutError::TooLarge)
    );
    let too_many = vec![edge(0, 0); MAX_EDGES + 1];
    assert_eq!(layout(1, &too_many, || false), Err(LayoutError::TooLarge));
    assert_eq!(
        layout(2, &[edge(0, 2)], || false),
        Err(LayoutError::InvalidInput)
    );
    assert_eq!(
        layout(2, &[edge(0, 1), edge(0, 1)], || false),
        Err(LayoutError::InvalidInput)
    );
    let calls = std::cell::Cell::new(0);
    assert_eq!(
        layout(3, &[], || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        }),
        Err(LayoutError::Cancelled)
    );
}

fn total_length(board: &BoardLayout) -> u64 {
    board
        .routes
        .iter()
        .flat_map(|route| route.points.windows(2))
        .map(|pair| u64::from(pair[0].x.abs_diff(pair[1].x) + pair[0].y.abs_diff(pair[1].y)))
        .sum()
}

#[test]
fn short_routes_use_free_intermediate_channels_and_remove_empty_outer_bands() {
    // Несколько дальних связей из разных уровней. Старая схема ведёт
    // каждую наружу над всей группой независимо от свободных коридоров.
    let mut edges = Vec::new();
    for row in 0..8 {
        for rank in 0..5 {
            edges.push(edge(rank * 8 + row, (rank + 1) * 8 + row));
        }
        edges.push(edge(row, 5 * 8 + row));
        edges.push(edge(8 + row, 4 * 8 + (row + 2) % 8));
        edges.push(edge(16 + row, 5 * 8 + (row + 1) % 8));
    }
    let topology = layers::Topology::new(48, &edges);
    let old = build_layout(&topology, 48, &edges, &|| false, false).unwrap();
    let new = build_layout(&topology, 48, &edges, &|| false, true).unwrap();
    assert!(old.validate(48, &edges));
    assert!(new.validate(48, &edges));
    assert!(total_length(&new) * 100 < total_length(&old) * 80);
    assert!(crossing_count(&new) < crossing_count(&old));
    assert!(new.bounds.width < old.bounds.width || new.bounds.height < old.bounds.height);
    let candidate = checked(48, &edges);
    if candidate != new {
        assert!(
            quality::measure(candidate.routes.iter())
                .substantially_clearer(quality::measure(new.routes.iter()))
        );
    }
    assert_eq!(new.routes.len(), edges.len());
}

#[test]
fn distant_sources_move_toward_their_dependencies_without_splitting_cycles() {
    // Добавочный источник работает только с конечными сервисами длинной цепочки.
    let edges = [
        edge(0, 1),
        edge(1, 2),
        edge(2, 3),
        edge(3, 4),
        edge(4, 5),
        edge(3, 6),
        edge(7, 4),
        edge(7, 5),
        edge(7, 6),
        edge(7, 8),
        edge(8, 7),
    ];
    let topology = layers::Topology::new(9, &edges);
    // Проверяем именно назначение рангов слоистой расстановки, а не
    // свободный вариант, в котором цикл может обойти карточки с любой стороны.
    let board = build_layout(&topology, 9, &edges, &|| false, false).unwrap();
    assert!(board.validate(9, &edges));
    checked(9, &edges);
    assert_eq!(board.cards[7].x, board.cards[8].x);
    assert_eq!(board.cards[7].x, board.cards[3].x);
}

#[test]
fn interlinked_build_shortens_both_routes_and_crossings_without_shrinking_cards() {
    // Обезличенная топология: хабы, дальние зависимости и отдельные компоненты.
    // До уплотнения: суммарная длина 73946, 537 пересечений, P90 1414.
    let edges = [
        (1, 2),
        (1, 3),
        (1, 40),
        (3, 2),
        (3, 21),
        (4, 27),
        (5, 27),
        (6, 45),
        (6, 46),
        (6, 47),
        (6, 48),
        (7, 2),
        (7, 3),
        (7, 38),
        (8, 17),
        (8, 38),
        (9, 8),
        (10, 11),
        (10, 49),
        (10, 50),
        (11, 21),
        (11, 49),
        (11, 51),
        (11, 52),
        (12, 27),
        (12, 41),
        (12, 42),
        (13, 21),
        (13, 27),
        (13, 35),
        (13, 38),
        (13, 44),
        (14, 21),
        (14, 38),
        (14, 53),
        (14, 54),
        (14, 55),
        (15, 14),
        (15, 16),
        (15, 27),
        (17, 39),
        (17, 56),
        (18, 21),
        (18, 38),
        (19, 21),
        (19, 42),
        (19, 55),
        (19, 57),
        (20, 27),
        (20, 44),
        (22, 21),
        (22, 38),
        (24, 10),
        (24, 17),
        (24, 27),
        (24, 41),
        (24, 42),
        (25, 21),
        (25, 39),
        (25, 49),
        (25, 50),
        (25, 58),
        (25, 59),
        (25, 60),
        (25, 61),
        (26, 17),
        (26, 21),
        (26, 38),
        (26, 50),
        (26, 62),
        (26, 63),
        (27, 21),
        (28, 27),
        (29, 13),
        (29, 27),
        (30, 17),
        (30, 27),
        (30, 38),
        (31, 27),
        (32, 27),
        (32, 42),
        (35, 44),
        (36, 27),
        (40, 2),
        (41, 38),
        (42, 41),
        (43, 21),
        (43, 25),
        (43, 38),
        (44, 39),
        (44, 53),
        (44, 59),
        (44, 60),
        (44, 61),
        (44, 63),
    ]
    .map(|(s, t)| edge(s, t));
    let topology = layers::Topology::new(64, &edges);
    let baseline = build_layout(&topology, 64, &edges, &|| false, true).unwrap();
    assert!(baseline.validate(64, &edges));
    // Не теряем предыдущую компактную раскладку: она остаётся безопасным
    // вариантом, если дополнительная оптимизация не имеет выигрыша.
    assert!(total_length(&baseline) < 35_500 && crossing_count(&baseline) < 160);
    let board = checked(64, &edges);
    assert!(
        board
            .cards
            .iter()
            .zip(&baseline.cards)
            .all(|(a, b)| a.width == b.width && a.height == b.height)
    );
    assert!(
        crossing_count(&board) <= 81,
        "цель реальной обезличенной топологии −40% пересечений"
    );
    assert!(
        quality::measure(board.routes.iter())
            .substantially_clearer(quality::measure(baseline.routes.iter()))
    );
    assert_eq!(board, checked(64, &edges));
}

#[test]
fn exact_crossing_sweep_matches_pairwise_count_and_rejects_unchanged_layout() {
    let edges: Vec<_> = (0..4)
        .flat_map(|s| (4..8).map(move |t| edge(s, t)))
        .collect();
    let board = checked(8, &edges);
    let measured = quality::measure(board.routes.iter());
    assert_eq!(measured.crossings(), crossing_count(&board));
    assert!(!measured.improves(quality::measure(board.routes.iter())));
}

#[test]
fn large_dense_hub_candidate_is_skipped_before_placement_or_grid_search() {
    let edges: Vec<_> = (0..20)
        .flat_map(|s| (20..40).map(move |t| edge(s, t)))
        .collect();
    let topology = layers::Topology::new(40, &edges);
    let c = &topology.components[0];
    let mut board = build_layout(&topology, 40, &edges, &|| false, false).unwrap();
    let old = board.clone();
    let size = (board.bounds.width, board.bounds.height);
    let never = || panic!("попытка вычислить заведомо слишком плотный кандидат");
    let result = hub::try_component(
        c,
        &topology,
        &edges,
        &mut board,
        size,
        &mut hub::Budget::default(),
        &never,
    )
    .unwrap();
    assert_eq!(size, result);
    assert_eq!(board, old);
}

#[test]
fn projected_required_map_has_few_crossings() {
    let edges = [
        (1, 2),
        (3, 2),
        (3, 21),
        (4, 27),
        (5, 27),
        (7, 2),
        (7, 3),
        (7, 38),
        (9, 8),
        (12, 27),
        (12, 41),
        (12, 42),
        (13, 21),
        (13, 27),
        (13, 35),
        (13, 38),
        (13, 44),
        (15, 16),
        (15, 27),
        (20, 27),
        (20, 44),
        (24, 10),
        (24, 27),
        (24, 41),
        (24, 42),
        (27, 21),
        (28, 27),
        (29, 13),
        (29, 27),
        (30, 27),
        (31, 27),
        (32, 27),
        (32, 42),
        (35, 44),
        (36, 27),
        (40, 2),
        (42, 41),
        (43, 21),
    ]
    .map(|(a, b)| edge(a, b));
    let board = checked(45, &edges);
    assert!(total_length(&board) < 9200);
    assert!(crossing_count(&board) <= 15);
    assert_eq!(board, checked(45, &edges));
}
#[test]
fn projected_transitive_chain_remains_planar() {
    let edges = [
        (0, 1),
        (0, 10),
        (0, 11),
        (1, 3),
        (1, 10),
        (1, 12),
        (1, 13),
        (2, 7),
        (2, 14),
        (4, 0),
        (4, 2),
        (4, 5),
        (4, 8),
        (4, 9),
        (5, 3),
        (8, 6),
        (9, 8),
    ]
    .map(|(a, b)| edge(a, b));
    let board = checked(15, &edges);
    assert!(total_length(&board) < 2200);
    assert_eq!(crossing_count(&board), 0);
    assert_eq!(board, checked(15, &edges));
}

#[test]
fn direct_and_bent_ports_are_valid_on_every_side_and_reject_wrong_approach() {
    let edge = [edge(0, 1)];
    let cases = [
        (
            WorldRect::new(16, 16, 208, 60),
            WorldRect::new(320, 16, 208, 60),
            WorldPoint::new(224, 40),
            WorldPoint::new(320, 40),
        ),
        (
            WorldRect::new(320, 16, 208, 60),
            WorldRect::new(16, 16, 208, 60),
            WorldPoint::new(320, 40),
            WorldPoint::new(224, 40),
        ),
        (
            WorldRect::new(16, 16, 208, 60),
            WorldRect::new(16, 144, 208, 60),
            WorldPoint::new(120, 76),
            WorldPoint::new(120, 144),
        ),
        (
            WorldRect::new(16, 144, 208, 60),
            WorldRect::new(16, 16, 208, 60),
            WorldPoint::new(120, 144),
            WorldPoint::new(120, 76),
        ),
    ];
    for (a, b, p, q) in cases {
        let board = BoardLayout {
            cards: vec![a, b],
            routes: vec![Route {
                edge: 0,
                points: vec![p, q],
            }],
            bounds: WorldRect::new(0, 0, 544, 240),
        };
        assert!(board.validate(2, &edge));
        let mut bad = board.clone();
        bad.routes[0].points.reverse();
        assert!(!bad.validate(2, &edge), "подмена направления ребра");
        let mut bad = board.clone();
        bad.routes[0].points[0] = WorldPoint::new(a.x + 12, a.y + 12);
        assert!(!bad.validate(2, &edge), "порт внутри карточки");
    }

    let mut board = BoardLayout {
        cards: vec![
            WorldRect::new(16, 16, 208, 60),
            WorldRect::new(320, 128, 208, 60),
        ],
        routes: vec![Route {
            edge: 0,
            points: vec![
                WorldPoint::new(120, 76),
                WorldPoint::new(120, 152),
                WorldPoint::new(320, 152),
            ],
        }],
        bounds: WorldRect::new(0, 0, 544, 240),
    };
    assert!(board.validate(2, &edge));
    board.routes[0].points.insert(1, WorldPoint::new(120, 80));
    assert!(!board.validate(2, &edge), "коллинеарные лишние повороты");
}

#[test]
fn cached_path_cannot_later_graze_its_own_card_outline() {
    let board = BoardLayout {
        cards: vec![
            WorldRect::new(16, 16, 208, 60),
            WorldRect::new(320, 128, 208, 60),
        ],
        routes: vec![Route {
            edge: 0,
            points: vec![
                WorldPoint::new(224, 40),
                WorldPoint::new(240, 40),
                WorldPoint::new(240, 76),
                WorldPoint::new(100, 76),
                WorldPoint::new(100, 152),
                WorldPoint::new(320, 152),
            ],
        }],
        bounds: WorldRect::new(0, 0, 544, 240),
    };
    assert!(!board.validate(2, &[edge(0, 1)]));
}

#[test]
fn shared_dependency_uses_distinct_sides_in_small_chain() {
    let edges = [
        edge(0, 2),
        edge(0, 4),
        edge(0, 5),
        edge(2, 1),
        edge(4, 3),
        edge(5, 4),
    ];
    let board = checked(6, &edges);
    let bends = board
        .routes
        .iter()
        .map(|r| r.points.len() - 2)
        .sum::<usize>();
    assert_eq!(crossing_count(&board), 0);
    assert!(bends <= 1);
    let r = board.cards[4];
    let side = |p: WorldPoint| {
        if p.x == r.x {
            0
        } else if p.x == r.right() {
            1
        } else if p.y == r.y {
            2
        } else {
            3
        }
    };
    assert_ne!(
        side(*board.routes[1].points.last().unwrap()),
        side(*board.routes[5].points.last().unwrap())
    );
}

#[test]
fn alternate_ports_choose_cleaner_side_of_fixed_obstacle() {
    let mut board = BoardLayout {
        cards: vec![
            WorldRect::new(16, 100, 208, 60),
            WorldRect::new(600, 100, 208, 60),
            WorldRect::new(320, 16, 208, 144),
        ],
        routes: vec![Route {
            edge: 0,
            points: vec![
                WorldPoint::new(224, 130),
                WorldPoint::new(256, 130),
                WorldPoint::new(256, 8),
                WorldPoint::new(560, 8),
                WorldPoint::new(560, 130),
                WorldPoint::new(600, 130),
            ],
        }],
        bounds: WorldRect::new(0, 0, 840, 220),
    };
    let edges = [edge(0, 1)];
    assert!(board.validate(3, &edges));
    let before = total_length(&board);
    alternatives::improve(
        &mut board,
        &edges,
        &mut alternatives::Budget::default(),
        &|| false,
    )
    .unwrap();
    assert!(board.validate(3, &edges));
    assert!(total_length(&board) < before);
    assert_eq!(board.routes[0].points.len(), 4);
    assert!(board.routes[0].points.iter().all(|p| p.y >= 160));
}

#[test]
fn candidate_leaves_planar_large_components_unchanged() {
    let edges: Vec<_> = (1..40).map(|id| edge(0, id)).collect();
    let topology = layers::Topology::new(40, &edges);
    let previous = build_layout(&topology, 40, &edges, &|| false, true).unwrap();
    assert_eq!(crossing_count(&previous), 0);
    assert_eq!(checked(40, &edges), previous);
}

#[test]
fn free_placement_improves_three_installed_topologies_without_squeezing_cards() {
    // Три реальные обезличенные топологии установленных плагинов.
    let cases: Vec<(usize, Vec<LayoutEdge>, usize)> = vec![
        (
            45,
            vec![
                edge(1, 2),
                edge(1, 3),
                edge(1, 40),
                edge(3, 2),
                edge(3, 21),
                edge(4, 27),
                edge(5, 27),
                edge(7, 2),
                edge(7, 3),
                edge(7, 38),
                edge(8, 17),
                edge(8, 38),
                edge(9, 8),
                edge(10, 11),
                edge(11, 21),
                edge(12, 27),
                edge(12, 41),
                edge(12, 42),
                edge(13, 21),
                edge(13, 27),
                edge(13, 35),
                edge(13, 38),
                edge(13, 44),
                edge(14, 21),
                edge(14, 38),
                edge(15, 14),
                edge(15, 16),
                edge(15, 27),
                edge(17, 39),
                edge(18, 21),
                edge(18, 38),
                edge(19, 21),
                edge(19, 42),
                edge(20, 27),
                edge(20, 44),
                edge(22, 21),
                edge(22, 38),
                edge(24, 10),
                edge(24, 17),
                edge(24, 27),
                edge(24, 41),
                edge(24, 42),
                edge(25, 21),
                edge(25, 39),
                edge(26, 17),
                edge(26, 21),
                edge(26, 38),
                edge(27, 21),
                edge(28, 27),
                edge(29, 13),
                edge(29, 27),
                edge(30, 17),
                edge(30, 27),
                edge(30, 38),
                edge(31, 27),
                edge(32, 27),
                edge(32, 42),
                edge(35, 44),
                edge(36, 27),
                edge(40, 2),
                edge(41, 38),
                edge(42, 41),
                edge(43, 21),
                edge(43, 25),
                edge(43, 38),
                edge(44, 39),
            ],
            26,
        ),
        (
            47,
            vec![
                edge(0, 20),
                edge(0, 23),
                edge(0, 33),
                edge(0, 43),
                edge(1, 11),
                edge(1, 35),
                edge(2, 20),
                edge(3, 33),
                edge(4, 33),
                edge(8, 14),
                edge(9, 33),
                edge(10, 33),
                edge(10, 45),
                edge(10, 46),
                edge(11, 33),
                edge(11, 35),
                edge(11, 40),
                edge(11, 45),
                edge(12, 13),
                edge(13, 33),
                edge(14, 40),
                edge(15, 20),
                edge(15, 33),
                edge(15, 41),
                edge(16, 20),
                edge(16, 40),
                edge(18, 38),
                edge(20, 42),
                edge(21, 4),
                edge(22, 33),
                edge(22, 40),
                edge(24, 26),
                edge(25, 26),
                edge(26, 6),
                edge(26, 11),
                edge(26, 17),
                edge(26, 18),
                edge(26, 35),
                edge(26, 39),
                edge(26, 46),
                edge(27, 26),
                edge(28, 26),
                edge(29, 26),
                edge(29, 43),
                edge(30, 26),
                edge(31, 25),
                edge(31, 26),
                edge(32, 41),
                edge(34, 33),
                edge(34, 40),
                edge(35, 33),
                edge(35, 40),
                edge(37, 8),
                edge(37, 11),
                edge(37, 18),
                edge(37, 23),
                edge(37, 35),
                edge(38, 33),
                edge(38, 40),
                edge(39, 20),
                edge(39, 33),
                edge(39, 40),
                edge(41, 42),
                edge(43, 14),
                edge(44, 33),
                edge(44, 40),
                edge(45, 10),
                edge(45, 11),
                edge(45, 20),
                edge(45, 33),
                edge(45, 35),
                edge(45, 40),
                edge(46, 41),
            ],
            52,
        ),
        (
            46,
            vec![
                edge(0, 9),
                edge(0, 22),
                edge(0, 25),
                edge(0, 30),
                edge(1, 7),
                edge(1, 21),
                edge(1, 30),
                edge(1, 33),
                edge(2, 4),
                edge(2, 9),
                edge(2, 32),
                edge(2, 33),
                edge(3, 4),
                edge(3, 23),
                edge(3, 30),
                edge(3, 45),
                edge(5, 11),
                edge(5, 22),
                edge(5, 25),
                edge(5, 30),
                edge(5, 33),
                edge(6, 30),
                edge(7, 25),
                edge(7, 30),
                edge(7, 33),
                edge(8, 23),
                edge(8, 25),
                edge(8, 30),
                edge(8, 32),
                edge(8, 33),
                edge(9, 25),
                edge(10, 28),
                edge(10, 45),
                edge(11, 21),
                edge(11, 30),
                edge(12, 11),
                edge(13, 26),
                edge(15, 25),
                edge(18, 30),
                edge(19, 31),
                edge(19, 33),
                edge(21, 31),
                edge(22, 30),
                edge(23, 30),
                edge(24, 24),
                edge(26, 9),
                edge(26, 22),
                edge(26, 25),
                edge(26, 30),
                edge(26, 33),
                edge(28, 30),
                edge(28, 33),
                edge(29, 21),
                edge(29, 30),
                edge(29, 31),
                edge(32, 30),
                edge(33, 32),
                edge(34, 11),
                edge(34, 25),
                edge(34, 33),
            ],
            57,
        ),
    ];
    for (n, edges, max_crossings) in cases {
        let topology = layers::Topology::new(n, &edges);
        let compact = build_layout(&topology, n, &edges, &|| false, true).unwrap();
        let previous = crossing_candidate::improve(&topology, &edges, compact, &|| false).unwrap();
        let board =
            crossing_candidate::improve_free(&topology, &edges, previous.clone(), &|| false)
                .unwrap();
        assert!(board.validate(n, &edges));
        assert_eq!(board.routes.len(), edges.len());
        assert!(
            quality::measure(board.routes.iter())
                .free_improvement(&quality::measure(previous.routes.iter()))
        );
        assert!(crossing_count(&board) <= max_crossings);
        assert!(
            board
                .cards
                .iter()
                .zip(&previous.cards)
                .all(|(a, b)| a.width == b.width && a.height == b.height)
        );
        let distinct_columns = |board: &BoardLayout| {
            board
                .cards
                .iter()
                .map(|r| r.x)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        };
        assert!(distinct_columns(&board) > distinct_columns(&previous));
        let refined = checked(n, &edges);
        for candidate in [&board, &refined] {
            for (i, a) in candidate.cards.iter().enumerate() {
                for b in &candidate.cards[..i] {
                    let gap = (a.x - b.right())
                        .max(b.x - a.right())
                        .max(a.y - b.bottom())
                        .max(b.y - a.bottom());
                    assert!(gap >= router::CARD_GAP);
                }
            }
        }
        assert!(
            quality::measure(refined.routes.iter())
                .free_improvement(&quality::measure(board.routes.iter())),
            "сокращаем и пересечения, и суммарную длину, не удлиняя хвост"
        );
        assert_eq!(refined, checked(n, &edges));
    }
}

#[test]
fn free_router_keeps_stubs_even_inside_foreign_card_projection() {
    let edges = [edge(0, 1), edge(1, 2)];
    let topology = layers::Topology::new(3, &edges);
    let group = &topology.components[0];
    for (x, y) in [(400, 180), (2248, 1872)] {
        let mut board = BoardLayout {
            cards: vec![
                WorldRect::new(72, 72, 208, 60),
                WorldRect::new(x, y, 208, 60),
                WorldRect::new(272, 300, 208, 60),
            ],
            routes: (0..2)
                .map(|edge| Route {
                    edge,
                    points: vec![],
                })
                .collect(),
            bounds: WorldRect::default(),
        };
        let ports = ports::assign(&edges, &board.cards).unwrap();
        let size = shortest::flexible_free(
            group,
            &mut board,
            &ports,
            &mut shortest::Budget::default(),
            &|| false,
        )
        .unwrap()
        .expect("свободная сетка с сохранёнными осями подхода");
        board.bounds = WorldRect::new(0, 0, size.0, size.1);
        assert!(board.validate(3, &edges));
    }
}
