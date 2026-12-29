use super::*;
use crate::ui::test_support::HeadlessContextExt;

#[test]
fn tree_width_retains_current_workspace_but_releases_previous_labels() {
    let context = Context::default();
    let label: Arc<str> = "old-folder/config.yml".into();
    let weak = Arc::downgrade(&label);
    context.data_mut(|data| {
        data.insert_temp(
            TreeWidth::id(),
            TreeWidth {
                epoch: 7,
                scale: 1_f32.to_bits(),
                rows: Arc::from([RowWidthKey {
                    label,
                    depth: 2,
                    bold: false,
                }]),
                width: 240.,
            },
        );
    });

    release_tree_width(&context, 7);
    assert!(weak.upgrade().is_some());
    assert_eq!(
        context.data(|data| data.get_temp::<TreeWidth>(TreeWidth::id()).unwrap().width),
        240.
    );

    release_tree_width(&context, 8);
    assert!(context.data(|data| data.get_temp::<TreeWidth>(TreeWidth::id()).is_none()));
    assert!(weak.upgrade().is_none());
}

#[test]
fn modal_tree_copies_both_axes_without_consuming_selection_or_restore() {
    use crate::{localization::Localization, workspace::FileId};
    use eframe::egui::{Context, RawInput};

    let context = Context::default();
    let studio = Studio::demo(&context, Localization::russian(), false, false, false);
    let mut panel = studio.presentation.model().project.unwrap();
    panel.epoch = 42;
    panel.rows = (0..220)
        .map(|id| ProjectRow {
            id: TreeId::File(FileId::Live(id)),
            label: format!("{id:03}-{}", "long-file-name-".repeat(10)).into(),
            depth: 0,
            item: TreeItem::File(FileKind::Text),
            selected: false,
            lead: false,
            parent: None,
            select_action: Action::Unavailable,
            activate_action: Action::Unavailable,
            disclosure_action: None,
        })
        .collect();
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(300., 400.));
    let frame = |panel: &ProjectModel, disabled: bool| {
        let mut actions = Vec::new();
        context
            .run_headless_ui(
                RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ui| {
                    if disabled {
                        ui.scope_builder(UiBuilder::new().disabled(), |ui| {
                            studio.project_panel(ui, rect, panel, &mut actions)
                        });
                    } else {
                        studio.project_panel(ui, rect, panel, &mut actions);
                    }
                },
            )
            .drop_without_applying_deltas();
        actions
    };
    let normal_scope = Id::unique(("project-tree", panel.epoch, panel.root));
    let scroll_salt = IdSalt::new("tree-viewport");
    let normal_id = normal_scope.with(scroll_salt);
    let frozen_id = normal_scope.with("frozen").with(scroll_salt);
    let history = Id::unique(("project-last-rendered-selection", panel.epoch, panel.root));
    panel.scroll = Some([37, 1200]);
    panel.restore_scroll = Some(TreeScrollRestore::Session);
    // Восстановление могло ещё не завершиться, когда открылась модалка.
    assert!(frame(&panel, true).is_empty());
    assert!(State::load(&context, normal_id).is_none());
    assert_eq!(
        State::load(&context, frozen_id).unwrap().clamped_offset(),
        vec2(37., 1200.)
    );
    frame(&panel, false);
    let before = State::load(&context, normal_id).unwrap().clamped_offset();
    assert_eq!(before, vec2(37., 1200.));
    panel.restore_scroll = None;
    panel.scroll = Some([0, 0]); // Снимок UI имеет приоритет над моделью.
    panel.rows[180].selected = true;
    panel.rows[180].lead = true;
    assert!(frame(&panel, true).is_empty());
    assert_eq!(
        State::load(&context, frozen_id).unwrap().clamped_offset(),
        before
    );
    assert_eq!(
        State::load(&context, normal_id).unwrap().clamped_offset(),
        before
    );
    assert_eq!(
        context.data_mut(|data| data.get_temp::<Option<TreeId>>(history)),
        Some(None)
    );
    frame(&panel, false);
    assert_eq!(
        context.data_mut(|data| data.get_temp::<Option<TreeId>>(history)),
        Some(Some(panel.rows[180].id))
    );
}

#[test]
fn tree_restore_changes_both_axes_without_losing_the_outgoing_frame() {
    use crate::{localization::Localization, workspace::FileId};
    use eframe::egui::{Context, RawInput, style::ScrollAnimation};

    let context = Context::default();
    let studio = Studio::demo(&context, Localization::russian(), false, false, false);
    context.global_style_mut(|style| style.scroll_animation = ScrollAnimation::none());
    let mut panel = studio.presentation.model().project.unwrap();
    let game = serde_json::from_value(serde_json::json!(1)).unwrap();
    let proxy = serde_json::from_value(serde_json::json!(2)).unwrap();
    panel.epoch = 44;
    panel.rows = (0..220)
        .map(|id| ProjectRow {
            id: TreeId::File(FileId::Live(id)),
            label: format!("{id:03}-{}", "long-file-name-".repeat(10)).into(),
            depth: 0,
            item: TreeItem::File(FileKind::Text),
            selected: false,
            lead: false,
            parent: None,
            select_action: Action::Unavailable,
            activate_action: Action::Unavailable,
            disclosure_action: None,
        })
        .collect();
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(300., 400.));
    let frame = |panel: &ProjectModel, mut actions: Vec<Action>| {
        context
            .run_headless_ui(
                RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ui| studio.project_panel(ui, rect, panel, &mut actions),
            )
            .drop_without_applying_deltas();
        actions
    };
    let offset = |root| {
        let id = Id::unique(("project-tree", panel.epoch, Some(root)))
            .with(IdSalt::new("tree-viewport"));
        State::load(&context, id).unwrap().clamped_offset()
    };

    panel.root = Some(game);
    panel.scroll = Some([37, 1200]);
    panel.restore_scroll = Some(TreeScrollRestore::Session);
    panel.rows[180].selected = true;
    panel.rows[180].lead = true;
    // Выделение из сессии не перебивает восстановленное смещение.
    let actions = frame(&panel, vec![Action::SelectRoot(proxy)]);
    assert_eq!(offset(game), vec2(37., 1200.));
    assert_eq!(
        actions,
        [
            Action::SetTreeScroll(game, 37, 1200),
            Action::SelectRoot(proxy)
        ]
    );

    panel.root = Some(proxy);
    panel.scroll = Some([72, 650]);
    panel.restore_scroll = Some(TreeScrollRestore::RootSwitch);
    panel.rows[180].selected = false;
    assert_eq!(
        frame(&panel, vec![]),
        [Action::SetTreeScroll(proxy, 72, 650)]
    );
    assert_eq!(offset(proxy), vec2(72., 650.));
    assert_eq!(offset(game), vec2(37., 1200.));

    // Явный переход к файлу в другом корне, например из поиска,
    // важнее сохранённого вертикального смещения.
    panel.root = Some(game);
    panel.scroll = Some([37, 1200]);
    panel.rows[180].selected = true;
    panel.rows[180].lead = true;
    frame(&panel, vec![]);
    // egui применяет рассчитанную цель в следующем кадре.
    panel.restore_scroll = None;
    frame(&panel, vec![]);
    assert!(offset(game).y > 3500.);
    assert_eq!(offset(proxy), vec2(72., 650.));

    // Если дерево стало короче, Y ограничивается, а длинные строки
    // всё ещё позволяют восстановить прежнее горизонтальное смещение.
    panel.root = Some(proxy);
    panel.scroll = Some([72, 650]);
    panel.restore_scroll = Some(TreeScrollRestore::RootSwitch);
    let mut tail = panel.rows.split_off(3);
    assert_eq!(frame(&panel, vec![]), [Action::SetTreeScroll(proxy, 72, 0)]);
    assert_eq!(offset(proxy), vec2(72., 0.));

    // Если строки стали короче, ограничивается только X.
    panel.rows.append(&mut tail);
    for row in &mut panel.rows {
        row.label = "short.yml".into();
        row.selected = false;
    }
    assert_eq!(
        frame(&panel, vec![]),
        [Action::SetTreeScroll(proxy, 0, 650)]
    );
    assert_eq!(offset(proxy), vec2(0., 650.));
}

#[test]
fn resizing_tree_does_not_invent_or_drop_horizontal_overflow() {
    use crate::{
        localization::Localization,
        presentation::{PanelId, Presentation},
        ui::layout::WorkbenchLayout,
        workspace::FileId,
    };
    use eframe::egui::{Color32, Context, Event, Modifiers, PointerButton, RawInput, Shape};

    for overflow in [false, true] {
        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Project, 220));
        let mut panel = studio.presentation.model().project.unwrap();
        panel.epoch = 46;
        panel.root = Some(serde_json::from_value(serde_json::json!(1)).unwrap());
        panel.rows = (0..100)
            .map(|id| ProjectRow {
                id: TreeId::File(FileId::Live(id)),
                label: if overflow && id == 99 {
                    "long-file-name-".repeat(10).into()
                } else {
                    "short.yml".into()
                },
                depth: 0,
                item: TreeItem::File(FileKind::Text),
                selected: false,
                lead: false,
                parent: None,
                select_action: Action::Unavailable,
                activate_action: Action::Unavailable,
                disclosure_action: None,
            })
            .collect();
        panel.scroll = Some([if overflow { 37 } else { 0 }, 0]);
        panel.restore_scroll = Some(TreeScrollRestore::Session);
        let state_id = Id::unique(("project-tree", panel.epoch, panel.root))
            .with(IdSalt::new("tree-viewport"));
        let window = Rect::from_min_size(
            Pos2::ZERO,
            vec2(
                1100. + 2. * (metrics::RAIL_WIDTH + metrics::ISLAND_INSET),
                600.,
            ),
        );
        let initial = WorkbenchLayout::new(window, &state.model())
            .project
            .unwrap();
        let start = initial.right_center() + vec2(metrics::ISLAND_GAP / 2., 0.);
        let [r, g, b, a] = studio.palette.scroll_thumb.to_be_bytes();
        let scrollbar_fill = Color32::from_rgba_unmultiplied(r, g, b, a);
        let mut time = 0.;
        let mut frame = |state: &mut Presentation, panel: &ProjectModel, events| {
            let mut actions = Vec::new();
            let mut input = RawInput {
                screen_rect: Some(window),
                time: Some(time),
                events,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&input.viewport_id)
                .unwrap()
                .native_pixels_per_point = Some(1.25);
            time += 0.25;
            let layout = WorkbenchLayout::new(window, &state.model());
            let rect = layout.project.unwrap();
            let out = context.run_headless_ui(input, |ui| {
                studio.project_panel(ui, rect, panel, &mut actions);
                studio.panel_dividers(ui, &layout, &mut actions);
            });
            for action in actions {
                if matches!(action, Action::ResizePanel(..)) {
                    state.dispatch(action);
                }
            }
            let bar = out.shapes.iter().any(|entry| {
                matches!(&entry.shape, Shape::Rect(shape)
                    if shape.fill == scrollbar_fill && shape.rect.width() > shape.rect.height())
            });
            out.drop_without_applying_deltas();
            (rect.width(), bar)
        };
        frame(&mut state, &panel, vec![]);
        panel.restore_scroll = None;
        frame(&mut state, &panel, vec![Event::PointerMoved(start)]);
        frame(
            &mut state,
            &panel,
            vec![Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
        );
        for dx in 1..=16 {
            let (width, bar) = frame(
                &mut state,
                &panel,
                vec![Event::PointerMoved(start + vec2(dx as f32, 0.))],
            );
            assert_eq!(
                bar, overflow,
                "overflow={overflow}, width={width}, drag={dx}"
            );
            assert_eq!(
                State::load(&context, state_id).unwrap().clamped_offset().x,
                if overflow { 37. } else { 0. },
            );
        }
        assert!(
            WorkbenchLayout::new(window, &state.model())
                .project
                .unwrap()
                .width()
                > initial.width() + 10.
        );
        if overflow {
            // Сворачивание ветви убирает из проекции единственное длинное имя.
            panel.rows.pop();
            frame(
                &mut state,
                &panel,
                vec![Event::PointerButton {
                    pos: start + vec2(16., 0.),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            assert!(!frame(&mut state, &panel, vec![]).1);
            assert_eq!(
                State::load(&context, state_id).unwrap().clamped_offset().x,
                0.
            );
        }
    }
}

#[test]
fn normal_tree_geometry_matches_reference_at_each_depth() {
    let row = Rect::from_min_size(pos2(0., 4.), vec2(340., metrics::TREE_ROW_HEIGHT));
    for depth in 0..6 {
        let geometry = RowGeometry::new(row, row, depth, true, 100.);
        let step = depth as f32 * 19.;
        assert_eq!(
            geometry.selection,
            Rect::from_min_max(pos2(12., 4.), pos2(328., 28.))
        );
        assert_eq!(geometry.disclosure.left(), 12. + step);
        assert_eq!(geometry.disclosure.center(), pos2(20. + step, 16.));
        assert_eq!(
            geometry.icon,
            Rect::from_min_size(pos2(33. + step, 8.), vec2(16., 16.))
        );
        assert_eq!(geometry.label, pos2(52. + step, 16.));
        assert!(geometry.disclosure.right() < geometry.icon.left());
        let text_width = 100.;
        let minimum = RowGeometry::width(depth, text_width);
        assert_eq!(minimum, geometry.label.x + text_width + 3. + 12.);
    }
}

#[test]
fn row_content_does_not_change_with_selection_or_scroll_translation() {
    let row = Rect::from_min_size(pos2(0., 0.), vec2(280., metrics::TREE_ROW_HEIGHT));
    let offset = vec2(-25., -12.);
    let original = RowGeometry::new(row, row, 3, true, 100.);
    let moved = RowGeometry::new(row.translate(offset), row, 3, true, 100.);
    // X выделения привязан к viewport, Y и содержимое — к самой строке.
    assert_eq!(
        moved.selection,
        original.selection.translate(vec2(0., offset.y))
    );
    assert_eq!(moved.disclosure, original.disclosure.translate(offset));
    assert_eq!(moved.icon, original.icon.translate(offset));
    assert_eq!(moved.label, original.label + offset);
}

#[test]
fn long_label_highlight_reaches_renderer_and_preserves_leaf_alignment() {
    let row = Rect::from_min_size(pos2(0., 0.), vec2(280., metrics::TREE_ROW_HEIGHT));
    let folder = RowGeometry::new(row, row, 5, true, 170.);
    let file = RowGeometry::new(row, row, 5, false, 170.);
    assert_eq!(folder.icon, file.icon);
    assert_eq!(folder.label, file.label);
    assert_eq!(file.selection.right(), file.label.x + 170. + 3. + 4.);
    assert_eq!(file.selection.left(), 12.);
}

#[test]
fn plugin_dividers_do_not_select_adjacent_rows_or_accept_file_drops() {
    use crate::{
        localization::Localization,
        presentation::{Control, PanelId, PluginRow, PluginsModel},
        workspace::{FileId, TreeSelectionMode},
    };
    use eframe::egui::{Event, Modifiers, PointerButton, RawInput, Shape};

    let context = Context::default();
    let studio = Studio::demo(&context, Localization::russian(), false, false, false);
    let root = serde_json::from_value(serde_json::json!(1)).unwrap();
    let epoch = 52;
    let first = TreeId::File(FileId::Live(0));
    let second = TreeId::File(FileId::Live(1));
    let entry = |id, label: &str| PluginRow::Tree {
        row: ProjectRow {
            id,
            label: label.into(),
            depth: 0,
            item: TreeItem::File(FileKind::Text),
            selected: false,
            lead: false,
            parent: None,
            select_action: Action::SelectTreeNode(id),
            activate_action: Action::ActivateTreeNode(id),
            disclosure_action: None,
        },
        version: None,
    };
    let panel = PluginsModel {
        root: Some(root),
        epoch,
        root_revision: 0,
        folder: None,
        ready: true,
        scroll: Some([0, 0]),
        restore_scroll: None,
        active: true,
        rows: vec![
            entry(first, "Alpha"),
            PluginRow::Separator,
            entry(second, "Unknown"),
            PluginRow::Separator,
            PluginRow::Name {
                name: "NoFolder".into(),
                version: Some("1.2.3".into()),
            },
        ],
        hide: Control {
            label: Key::PluginsHide,
            icon: Icon::HideToolWindow,
            action: Action::HidePanel(PanelId::Plugins),
            enabled: true,
            selected: false,
            active: false,
        },
        dependencies: Control {
            label: Key::PluginBoardOpen,
            icon: Icon::DependencyGraph,
            action: Action::OpenPluginDependencies(root),
            enabled: true,
            selected: false,
            active: false,
        },
        notice: None,
    };
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(300., 400.));
    let mut time = 0.;
    let mut frame = |events| {
        let mut actions = Vec::new();
        time += 0.2;
        let out = context.run_headless_ui(
            RawInput {
                screen_rect: Some(rect),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ui| studio.plugins_panel(ui, rect, &panel, &mut actions),
        );
        // Координаты фактических нарисованных разделителей, не копия layout.
        let dividers: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::LineSegment { points, stroke }
                    if stroke.color == color(studio.palette.outline)
                        && (points[1].x - points[0].x).abs() > 200.
                        && points[1].y == points[0].y =>
                {
                    Some(points[0].lerp(points[1], 0.5))
                }
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
        actions.retain(|action| !matches!(action, Action::SetPluginsScroll(..)));
        (actions, dividers)
    };
    frame(vec![]);
    let (_, dividers) = frame(vec![]);
    assert_eq!(dividers.len(), 2);
    let neighbor_distance =
        (metrics::TREE_ROW_HEIGHT + metrics::PLUGINS_GROUP_SEPARATOR_HEIGHT) / 2.;
    let first_row = dividers[0] - vec2(0., neighbor_distance);
    let second_row = dividers[0] + vec2(0., neighbor_distance);

    // Разделители не становятся ни drop-целями, ни строками выбора.
    #[cfg(target_os = "linux")]
    {
        let areas = crate::ui::file_drop::DropView::surface_areas(&context);
        let zoom = context.zoom_factor();
        let contained = |point: Pos2| {
            let physical = pos2(point.x * zoom, point.y * zoom);
            areas.iter().any(|area| area.contains(physical))
        };
        assert!(contained(first_row));
        assert!(contained(second_row));
        assert!(dividers.iter().all(|&point| !contained(point)));
    }

    let mut click = |point, button| {
        let mut actions = frame(vec![Event::PointerMoved(point)]).0;
        for pressed in [true, false] {
            actions.extend(
                frame(vec![Event::PointerButton {
                    pos: point,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                }])
                .0,
            );
        }
        actions
    };
    // Позитивные контроли: соседние настоящие строки всё ещё реагируют.
    assert_eq!(
        click(first_row, PointerButton::Primary),
        [Action::SelectTreeMember(
            TreePanel::Plugins,
            root,
            epoch,
            first,
            TreeSelectionMode::Replace,
        )]
    );
    for center in dividers {
        let inside = metrics::PLUGINS_GROUP_SEPARATOR_HEIGHT / 2. - 1.;
        for dy in [-inside, 0., inside] {
            for button in [PointerButton::Primary, PointerButton::Secondary] {
                let point = center + vec2(0., dy);
                assert!(click(point, button).is_empty(), "{point:?} {button:?}");
                assert!(!drag::captured(&context));
                assert!(!eframe::egui::Popup::is_any_open(&context));
            }
        }
    }
    assert_eq!(
        click(second_row, PointerButton::Primary),
        [Action::SelectTreeMember(
            TreePanel::Plugins,
            root,
            epoch,
            second,
            TreeSelectionMode::Replace,
        )]
    );
}
