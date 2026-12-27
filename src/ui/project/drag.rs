//! Только геометрия и жизненный цикл жеста. Никаких путей/FS в UI.
use super::interaction::TreeDropAreas;
use crate::{
    presentation::{
        Action, Presentation, ProjectRow, TreeBatchDragProof, TreeBatchIntent, TreeBatchSeed,
        TreeItem, TreeMoveIntent, TreeMoveSeed,
    },
    workspace::{FolderId, TreeId, TreePanel},
};
use eframe::egui::{self, Context, Event, Id, PointerButton, Pos2, Rect};
use std::{sync::Arc, time::Duration};

const THRESHOLD: f32 = 6.;
const EXPAND_DELAY: f64 = 0.6;
const EDGE: f32 = 28.;
const KEY: &str = "project-tree-internal-drag";

#[derive(Clone)]
enum DragSeed {
    File(TreeMoveSeed),
    Batch(TreeBatchSeed, Option<Arc<TreeBatchDragProof>>),
}

impl DragSeed {
    fn new(presentation: &Presentation, panel: TreePanel, node: TreeId) -> Option<Self> {
        if let TreeId::File(file) = node
            && !presentation.tree_selection_group(panel, node)
        {
            presentation.tree_move_seed_in(panel, file).map(Self::File)
        } else {
            let seed = presentation.tree_batch_seed(panel, node)?;
            Some(Self::Batch(seed, presentation.tree_batch_drag_proof(seed)))
        }
    }

    fn current(&self, presentation: &Presentation, panel: TreePanel) -> bool {
        match self {
            Self::File(seed) => {
                seed.panel == panel
                    && presentation.tree_move_seed_in(panel, seed.file) == Some(*seed)
            }
            Self::Batch(seed, _) => {
                seed.panel == panel && presentation.tree_batch_seed_current(*seed)
            }
        }
    }

    fn target_valid(&self, presentation: &Presentation, folder: Option<FolderId>) -> bool {
        match self {
            Self::File(seed) => presentation.tree_move_target_valid(TreeMoveIntent {
                seed: *seed,
                folder,
            }),
            Self::Batch(_, proof) => proof
                .as_ref()
                .is_some_and(|proof| presentation.tree_batch_drag_target_valid(proof, folder)),
        }
    }

    fn invalid_snapshot(&self) -> bool {
        matches!(self, Self::Batch(_, None))
    }

    fn drop_action(&self, folder: Option<FolderId>) -> Action {
        match self {
            Self::File(seed) => Action::PrepareMove(TreeMoveIntent {
                seed: *seed,
                folder,
            }),
            Self::Batch(seed, _) => Action::MoveTreeBatch(TreeBatchIntent {
                seed: *seed,
                folder,
            }),
        }
    }

    fn expand_action(&self, folder: FolderId) -> Action {
        match self {
            Self::File(seed) => Action::ExpandTreeDropFolder(TreeMoveIntent {
                seed: *seed,
                folder: Some(folder),
            }),
            Self::Batch(seed, _) => Action::ExpandBatchDropFolder(TreeBatchIntent {
                seed: *seed,
                folder: Some(folder),
            }),
        }
    }
}

#[derive(Clone)]
struct Held {
    seed: DragSeed,
    label: Arc<str>,
    start: Pos2,
    dragging: bool,
    hover: Option<(FolderId, f64)>,
}

#[derive(Clone, Default)]
struct State {
    held: Option<Held>,
    event_frame: Option<u64>,
    consumed_frame: Option<u64>,
}
impl State {
    fn load(ctx: &Context) -> Self {
        ctx.data(|d| d.get_temp(Id::unique(KEY)))
            .unwrap_or_default()
    }
    fn store(self, ctx: &Context) {
        ctx.data_mut(|d| d.insert_temp(Id::unique(KEY), self));
    }
}

pub(in crate::ui) struct HitRow<'a> {
    pub row: &'a ProjectRow,
    pub rect: Rect,
    pub owns_press: bool,
}

pub(in crate::ui) struct Visual {
    pub label: Arc<str>,
    pub position: Pos2,
    pub destination: Option<Rect>,
}

pub(in crate::ui) fn captured(ctx: &Context) -> bool {
    let state = State::load(ctx);
    state.held.is_some() || state.consumed_frame == Some(ctx.cumulative_frame_nr())
}
pub(in crate::ui) fn cancel(ctx: &Context) {
    let mut state = State::load(ctx);
    if state.held.take().is_some() {
        state.consumed_frame = Some(ctx.cumulative_frame_nr());
        state.store(ctx);
        ctx.request_repaint();
    }
}

pub(in crate::ui) fn wants_rows(ctx: &Context) -> bool {
    captured(ctx) || ctx.input(|i| i.pointer.button_pressed(PointerButton::Primary))
}

/// Autoscroll не меняет цель жеста. Она заново вычисляется по фактическим
/// обрезанным строкам этого кадра, в частности при отпускании кнопки.
pub(in crate::ui) fn scroll_delta(ctx: &Context, body: Rect) -> f32 {
    if !State::load(ctx).held.is_some_and(|held| held.dragging) {
        return 0.;
    }
    ctx.input(|i| {
        if i.pointer.button_released(PointerButton::Primary) || !i.pointer.primary_down() {
            return 0.;
        }
        let Some(p) = i.pointer.latest_pos().filter(|p| body.contains(*p)) else {
            return 0.;
        };
        let direction =
            ((p.y - (body.bottom() - EDGE)).max(0.) - ((body.top() + EDGE) - p.y).max(0.)) / EDGE;
        direction.clamp(-1., 1.) * 480. * i.stable_dt.clamp(1. / 120., 1. / 30.)
    })
}

fn folder_at(
    rows: &[HitRow<'_>],
    areas: &TreeDropAreas,
    position: Pos2,
) -> Option<(Option<FolderId>, Rect, Option<FolderId>)> {
    let (bounds, folder) = areas.at(position)?;
    let target = folder
        .and_then(|id| rows.iter().find(|row| row.row.id == TreeId::Folder(id)))
        .map_or(bounds, |hit| hit.rect.intersect(areas.viewport));
    let expand = rows
        .iter()
        .find(|row| row.rect.intersect(areas.viewport).contains(position))
        .and_then(|hit| match (hit.row.id, hit.row.item) {
            (
                TreeId::Folder(id),
                TreeItem::Folder {
                    expanded: false, ..
                },
            ) => hit.row.disclosure_action.map(|_| id),
            _ => None,
        });
    Some((folder, target, expand))
}

fn source_at(rows: &[HitRow<'_>], body: Rect, position: Pos2) -> Option<(TreeId, Arc<str>)> {
    let hit = rows
        .iter()
        .find(|r| r.owns_press && r.rect.intersect(body).contains(position))?;
    Some((hit.row.id, hit.row.label.clone()))
}

pub(in crate::ui) fn frame(
    ctx: &Context,
    presentation: &Presentation,
    areas: &TreeDropAreas,
    rows: &[HitRow<'_>],
    layer: egui::LayerId,
    allowed: bool,
    actions: &mut Vec<Action>,
) -> Option<Visual> {
    let mut state = State::load(ctx);
    let frame = ctx.cumulative_frame_nr();
    if !allowed
        || egui::Popup::is_any_open(ctx)
        || !ctx.input(|i| i.focused)
        || state
            .held
            .as_ref()
            .is_some_and(|held| !held.seed.current(presentation, areas.panel))
    {
        cancel(ctx);
        return None;
    }
    if state.held.is_none() && !wants_rows(ctx) {
        return None;
    }

    let (events, now, pos, primary_down) = ctx.input(|i| {
        (
            if state.event_frame == Some(frame) {
                Vec::new()
            } else {
                i.raw.events.clone()
            },
            i.time,
            i.pointer.latest_pos(),
            i.pointer.primary_down(),
        )
    });
    state.event_frame = Some(frame);
    let unobscured = |position| {
        ctx.layer_id_at(position)
            .is_none_or(|actual| actual == layer)
    };

    for event in events {
        match event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            } => {
                if state.held.take().is_some() {
                    state.consumed_frame = Some(frame);
                } else if modifiers.is_none()
                    && unobscured(pos)
                    && let Some((node, label)) = source_at(rows, areas.viewport, pos)
                    && let Some(seed) = DragSeed::new(presentation, areas.panel, node)
                {
                    let label = match &seed {
                        DragSeed::Batch(batch, _) => {
                            presentation.tree_batch_drag_label(*batch, label)
                        }
                        DragSeed::File(_) => label,
                    };
                    state.held = Some(Held {
                        seed,
                        label,
                        start: pos,
                        dragging: false,
                        hover: None,
                    });
                }
            }
            Event::PointerMoved(pos) => {
                if let Some(held) = &mut state.held {
                    held.dragging |= pos.distance(held.start) >= THRESHOLD;
                }
            }
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                ..
            } => {
                if let Some(held) = state.held.take()
                    && held.dragging
                {
                    state.consumed_frame = Some(frame);
                    if unobscured(pos)
                        && let Some((folder, _, _)) = folder_at(rows, areas, pos)
                    {
                        if held.seed.target_valid(presentation, folder)
                            || held.seed.invalid_snapshot()
                        {
                            actions.push(held.seed.drop_action(folder));
                        }
                    }
                }
            }
            Event::PointerButton { .. }
            | Event::PointerGone
            | Event::WindowFocused(false)
            | Event::Key {
                key: egui::Key::Escape,
                pressed: true,
                ..
            } if state.held.take().is_some() => {
                state.consumed_frame = Some(frame);
            }
            _ => {}
        }
    }
    if !primary_down && state.held.take().is_some() {
        // Потерянное отпускание не является drop.
        state.consumed_frame = Some(frame);
    }
    let visual = if let Some(held) = state.held.as_mut().filter(|held| held.dragging)
        && let Some(position) = pos
    {
        let target = folder_at(rows, areas, position)
            .filter(|_| unobscured(position))
            .filter(|(folder, _, _)| held.seed.target_valid(presentation, *folder));
        if let Some(folder) = target.and_then(|(_, _, folder)| folder) {
            let since = held
                .hover
                .filter(|(previous, _)| *previous == folder)
                .map_or(now, |(_, since)| since);
            held.hover = Some((folder, since));
            if now - since >= EXPAND_DELAY {
                actions.push(held.seed.expand_action(folder));
                held.hover = Some((folder, now + 60.));
                ctx.request_repaint();
            } else if since <= now {
                ctx.request_repaint_after(Duration::from_secs_f64(EXPAND_DELAY - (now - since)));
            }
        } else {
            held.hover = None;
        }
        Some(Visual {
            label: held.label.clone(),
            position,
            destination: target.map(|(_, rect, _)| rect),
        })
    } else {
        None
    };
    state.store(ctx);
    visual
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "linux", windows))]
    use crate::ui::test_support::HeadlessContextExt;
    use crate::{
        presentation::{FileKind, FolderKind},
        workspace::{FileId, FolderId, TreePanel},
    };

    fn test_areas(body: Rect, blank: Rect, rows: &[HitRow<'_>]) -> TreeDropAreas {
        let mut areas = TreeDropAreas::new(TreePanel::Files, body, Some((blank, None)));
        for row in rows {
            areas.row(
                row.rect,
                match row.row.id {
                    TreeId::Folder(id) => Some(id),
                    TreeId::File(_) => row.row.parent,
                },
            );
        }
        areas
    }

    #[test]
    fn exact_clipped_hit_targets_file_parent_folder_and_root_never_outside() {
        let root = Rect::from_min_max(egui::pos2(0., 10.), egui::pos2(100., 90.));
        let folder = FolderId::Live(9);
        let row = |id, item, parent| ProjectRow {
            id,
            label: "row".into(),
            depth: 0,
            item,
            selected: false,
            lead: false,
            parent,
            select_action: Action::Unavailable,
            activate_action: Action::Unavailable,
            disclosure_action: Some(Action::ToggleFolder(folder)),
        };
        let a = row(
            TreeId::Folder(folder),
            TreeItem::Folder {
                kind: FolderKind::Directory,
                expanded: false,
            },
            None,
        );
        let b = row(
            TreeId::File(FileId::Live(10)),
            TreeItem::File(FileKind::Text),
            Some(folder),
        );
        let rows = [
            HitRow {
                row: &a,
                owns_press: false,
                rect: Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(100., 30.)),
            },
            HitRow {
                row: &b,
                owns_press: false,
                rect: Rect::from_min_max(egui::pos2(0., 30.), egui::pos2(100., 50.)),
            },
        ];
        let areas = test_areas(root, root.with_min_y(65.), &rows);
        assert!(folder_at(&rows, &areas, egui::pos2(5., 5.)).is_none());
        assert!(folder_at(&rows, &areas, egui::pos2(5., 55.)).is_none());
        assert_eq!(
            folder_at(&rows, &areas, egui::pos2(5., 20.)).unwrap().0,
            Some(folder)
        );
        assert_eq!(
            folder_at(&rows, &areas, egui::pos2(5., 40.)).unwrap().0,
            Some(folder)
        );
        assert_eq!(
            folder_at(&rows, &areas, egui::pos2(5., 70.)).unwrap().0,
            None
        );
        assert!(folder_at(&rows, &areas, egui::pos2(105., 40.)).is_none());
    }
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn gesture_requires_owned_press_threshold_and_exact_primary_release() {
        use crate::{
            localization::Localization,
            presentation::{Effect, ProjectAction, ProjectCompletion},
            workspace::Workspace,
        };
        use msstudio::projects::{Project, ProjectRepository};
        use std::{
            fs,
            path::PathBuf,
            time::{SystemTime, UNIX_EPOCH},
        };
        struct Area(PathBuf);
        impl Drop for Area {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let area = Area(std::env::temp_dir().join(format!(
                "msstudio-gesture-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        let root_path = area.0.join("server");
        fs::create_dir_all(root_path.join("a")).unwrap();
        fs::create_dir(root_path.join("b")).unwrap();
        fs::write(root_path.join("source.txt"), "test").unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let project: Project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root_path).unwrap();
        let root = &project.roots()[0];
        let tree = project.scan_root(&root.id()).unwrap();
        let mut workspace = Workspace::for_project(&project);
        workspace.append_root(root, Ok(Some(&tree)), true);
        let mut state = Presentation::new(Localization::russian());
        assert!(matches!(
            state.dispatch(Action::ManageProjects),
            Effect::Project(_)
        ));
        state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
        assert!(matches!(
            state.dispatch_project(ProjectAction::Open(project.id())),
            Effect::Project(_)
        ));
        state.complete_project(ProjectCompletion::Opened(Ok((project.clone(), workspace))));

        let panel = state.model().project.unwrap();
        let row_a = panel.rows.iter().find(|r| r.label.as_ref() == "a").unwrap();
        let row_b = panel.rows.iter().find(|r| r.label.as_ref() == "b").unwrap();
        let source = panel
            .rows
            .iter()
            .find(|r| r.label.as_ref() == "source.txt")
            .unwrap();
        let TreeId::File(file) = source.id else {
            unreachable!()
        };
        let TreeId::Folder(b) = row_b.id else {
            unreachable!()
        };
        let seed = state.tree_move_seed(file).unwrap();
        let body = Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(100., 100.));
        let start = egui::pos2(15., 60.);
        let first = egui::pos2(15., 15.);
        let last = egui::pos2(15., 40.);
        let hit_rows = |owned: bool, source_visible: bool| {
            let mut rows = vec![
                HitRow {
                    row: row_a,
                    owns_press: false,
                    rect: Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(100., 25.)),
                },
                HitRow {
                    row: row_b,
                    owns_press: false,
                    rect: Rect::from_min_max(egui::pos2(0., 25.), egui::pos2(100., 50.)),
                },
            ];
            if source_visible {
                rows.push(HitRow {
                    row: source,
                    owns_press: owned,
                    rect: Rect::from_min_max(egui::pos2(0., 50.), egui::pos2(100., 75.)),
                });
            }
            rows
        };
        let pointer = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for scenario in 0..7 {
            let ctx = Context::default();
            let mut time = 0.;
            let mut step = |events: Vec<Event>, owned: bool, source_visible: bool| {
                time += 0.18;
                let rows = hit_rows(owned, source_visible);
                let areas = test_areas(body, body.with_min_y(75.), &rows);
                let mut actions = Vec::new();
                let out = ctx.run_headless_ui(
                    egui::RawInput {
                        screen_rect: Some(body),
                        focused: true,
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let _ = frame(
                            ui.ctx(),
                            &state,
                            &areas,
                            &rows,
                            ui.layer_id(),
                            true,
                            &mut actions,
                        );
                        if captured(ui.ctx()) {
                            super::super::super::file_drop::DropView::new(
                                panel.epoch,
                                seed.root,
                                seed.revision,
                                test_areas(body, body, &rows),
                            )
                            .show(ui.ctx());
                            assert!(
                                super::super::super::file_drop::DropView::target(
                                    ui.ctx(),
                                    &state,
                                    start
                                )
                                .is_none()
                            );
                        }
                    },
                );
                out.drop_without_applying_deltas();
                actions
            };
            assert!(
                step(
                    vec![
                        Event::PointerMoved(start),
                        pointer(start, PointerButton::Primary, true)
                    ],
                    scenario != 0,
                    true
                )
                .is_empty()
            );
            let hovered = if scenario == 1 {
                start + egui::vec2(1., 1.)
            } else {
                first
            };
            assert!(step(vec![Event::PointerMoved(hovered)], true, scenario != 5).is_empty());
            match scenario {
                // Source overlay didn't own initial press.
                0 => assert!(
                    step(
                        vec![pointer(last, PointerButton::Primary, false)],
                        false,
                        true
                    )
                    .is_empty()
                ),
                // No threshold movement.
                1 => assert!(
                    step(
                        vec![pointer(hovered, PointerButton::Primary, false)],
                        true,
                        true
                    )
                    .is_empty()
                ),
                // Secondary release while primary remains held cancels.
                2 => {
                    assert!(
                        step(
                            vec![pointer(last, PointerButton::Secondary, false)],
                            true,
                            true
                        )
                        .is_empty()
                    );
                    assert!(
                        step(
                            vec![pointer(last, PointerButton::Primary, false)],
                            true,
                            true
                        )
                        .is_empty()
                    );
                }
                // Outside never snaps to nearest row.
                3 => assert!(
                    step(
                        vec![pointer(
                            egui::pos2(110., 40.),
                            PointerButton::Primary,
                            false
                        )],
                        true,
                        true
                    )
                    .is_empty()
                ),
                4 => {
                    let escape = Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    };
                    assert!(step(vec![escape], true, true).is_empty());
                    assert!(
                        step(
                            vec![pointer(last, PointerButton::Primary, false)],
                            true,
                            true
                        )
                        .is_empty()
                    );
                }
                // Source already offscreen; release over DIFFERENT current
                // row than previous hover must target b, not a.
                5 => assert_eq!(
                    step(
                        vec![pointer(last, PointerButton::Primary, false)],
                        false,
                        false
                    ),
                    [Action::PrepareMove(TreeMoveIntent {
                        seed,
                        folder: Some(b)
                    })]
                ),
                // Focus потерян в середине удержания: позднее
                // отпускание после возвращения в окно не переносит файл.
                6 => {
                    assert!(step(vec![Event::WindowFocused(false)], true, true).is_empty());
                    assert!(
                        step(
                            vec![
                                Event::WindowFocused(true),
                                pointer(last, PointerButton::Primary, false)
                            ],
                            true,
                            true
                        )
                        .is_empty()
                    );
                }
                _ => unreachable!(),
            }
        }
    }
}
