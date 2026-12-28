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
    assert_eq!(board.routes[0].points.len(), 6);
    assert_eq!(board.routes[3].points.len(), 4);
    assert_eq!(board.routes[4].points.len(), 6);
}

#[test]
fn long_route_stays_outside_other_columns() {
    let edges = [edge(0, 1), edge(1, 2), edge(0, 2)];
    let board = checked(3, &edges);
    let route = &board.routes[2].points;
    assert_eq!(route.len(), 6);
    assert!(route[2].y < board.cards[1].y);
    assert!(route[3].y < board.cards[1].y);
    assert!(route[2].x < board.cards[1].x);
    assert!(route[3].x > board.cards[1].right());
}

fn crossing_count(board: &BoardLayout) -> usize {
    let mut count = 0;
    for route in &board.routes {
        for h in route.points.windows(2).step_by(2) {
            for other in board.routes.iter().filter(|other| other.edge != route.edge) {
                for v in other.points.windows(2).skip(1).step_by(2) {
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
    assert_eq!(new, checked(48, &edges));
    assert_eq!(new.routes.len(), edges.len());
}
