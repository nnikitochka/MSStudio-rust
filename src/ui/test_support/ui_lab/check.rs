use super::{
    fixture,
    observe::{self, History, Observation, Text},
    registry::CaseRun,
};
use crate::localization::{Key, Localization};
use eframe::egui::Rect;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Failure {
    pub rule: &'static str,
    pub element: String,
    pub detail: String,
}

fn failure(out: &mut Vec<Failure>, rule: &'static str, element: &str, detail: impl Into<String>) {
    out.push(Failure {
        rule,
        element: element.into(),
        detail: detail.into(),
    });
}

fn visible(rect: Rect, clip: Rect) -> bool {
    rect.is_finite()
        && clip.is_finite()
        && rect.is_positive()
        && clip.is_positive()
        && rect.intersect(clip).is_positive()
}

fn widget(rows: &[Observation], id: &str) -> Option<Rect> {
    rows.iter()
        .find(|row| row.id == id && visible(observe::rect(row.rect), observe::rect(row.clip)))
        .map(|row| observe::rect(row.rect))
}

fn fully_visible_text(text: &Text) -> bool {
    let rect = observe::rect(text.rect);
    let clip = observe::rect(text.clip);
    visible(rect, clip) && clip.expand(1.).contains_rect(rect)
}

/// Only controls in these known scrolling views can rely on another frame.
/// A popped-up or fixed/footer control must still be visible in the final frame.
#[derive(Clone, Copy)]
enum ScrollParent {
    Run,
    Materials,
}

impl ScrollParent {
    fn row(self, rows: &[Observation]) -> Option<&Observation> {
        rows.iter().find(|row| match self {
            Self::Run => matches!(row.id.as_str(), "run.body" | "run.scroll.viewport"),
            Self::Materials => row.id == "materials.body",
        })
    }

    fn viewport(self, rows: &[Observation]) -> Option<Rect> {
        let row = self.row(rows)?;
        let rect = observe::rect(row.rect);
        let clip = observe::rect(row.clip);
        visible(rect, clip).then(|| rect.intersect(clip))
    }

    fn scrolling_viewport(self, rows: &[Observation]) -> Option<Rect> {
        let state = self.row(rows)?.scroll?;
        (state.maximum_y.is_finite() && state.maximum_y > 1.)
            .then(|| self.viewport(rows))
            .flatten()
    }
}

fn scroll_parent(run: &CaseRun, id: &str) -> Option<ScrollParent> {
    match (run.case.as_str(), id) {
        ("run.jvm", "run.jvm.initial" | "run.jvm.maximum")
        | ("run.program", "run.program.arguments")
        | (
            "run.java",
            "run.java.combo" | "run.java.refresh" | "run.java.path" | "run.java.add"
            | "run.java.browse",
        ) => Some(ScrollParent::Run),
        ("materials", "materials.list") => Some(ScrollParent::Materials),
        _ => None,
    }
}

fn reached_control(rows: &[Observation], id: &str, parent_viewport: Option<Rect>) -> bool {
    let Some(row) = rows.iter().find(|row| row.id == id) else {
        return false;
    };
    let rect = observe::rect(row.rect);
    let mut clip = observe::rect(row.clip);
    if let Some(viewport) = parent_viewport {
        clip = clip.intersect(viewport);
    }
    if !visible(rect, clip) {
        return false;
    }
    // These are viewports/regions which can be larger than their parent;
    // ordinary controls must be fully reachable, not merely intersect it.
    if matches!(id, "materials.list" | "run.program.arguments") {
        rect.left() >= clip.left() - 1. && rect.right() <= clip.right() + 1.
    } else {
        clip.expand(1.).contains_rect(rect)
    }
}

fn reached_widget(run: &CaseRun, id: &str, rows: &[Observation], history: &History) -> bool {
    let Some(parent) = scroll_parent(run, id) else {
        return widget(rows, id).is_some();
    };
    if reached_control(rows, id, parent.viewport(rows)) {
        return true;
    }
    history.frames.iter().any(|frame| {
        parent
            .scrolling_viewport(&frame.rows)
            .is_some_and(|viewport| reached_control(&frame.rows, id, Some(viewport)))
    })
}

fn required_widgets(run: &CaseRun) -> Option<Vec<&'static str>> {
    // Every registered case has nonempty requirements. Unknown cases fail
    // closed; adding a manifest entry cannot silently make it pass.
    let base: &[&str] = match run.case.as_str() {
        "settings" => &[
            "settings.search",
            "dialog.primary",
            "settings.footer.cancel",
            "settings.footer.apply",
        ],
        "logs" => &["logs.search"],
        "materials" => &["materials.body", "materials.close"],
        "project.manager" => &["project.footer.close"],
        "run.jvm" | "run.program" | "run.java" => &[
            "dialog.primary",
            "run.footer.cancel",
            "run.header.title",
            "run.header.build",
        ],
        "chrome" => &["chrome.project", "chrome.project.logo"],
        "workbench" => &[
            "workbench.toolbar",
            "workbench.editor",
            "workbench.status",
            "chrome.project",
            "chrome.project.logo",
        ],
        "dialog.move" | "dialog.undo" if run.variant == "uncertain" => &["dialog.close"],
        "dialog.import" => &[
            "dialog.import.cancel",
            "dialog.import.rename",
            "dialog.import.replace",
        ],
        "dialog.save" => &["dialog.save.cancel"],
        "dialog.delete" | "dialog.move" | "dialog.undo" | "dialog.large" | "dialog.terminal"
        | "dialog.name" => &["dialog.primary"],
        _ => return None,
    };
    if !run.validate() {
        return None;
    }
    let mut required = base.to_vec();
    match (run.case.as_str(), run.variant.as_str()) {
        ("settings", "extensions" | "extensions-disabled" | "extensions-inactive") => {
            required.extend(["settings.extensions.page", "settings.extensions.toggle"])
        }
        ("materials", "scrolled") => required.push("materials.list"),
        ("project.manager", "add" | "filled" | "relink" | "remove")
        | ("dialog.save", "timeout") => required.push("dialog.primary"),
        ("run.jvm", variant) if variant != "loading" => {
            required.extend(["run.jvm.initial", "run.jvm.maximum"]);
        }
        ("run.program", _) => required.push("run.program.arguments"),
        ("run.java", _) => required.extend([
            "run.java.combo",
            "run.java.refresh",
            "run.java.path",
            "run.java.add",
            "run.java.browse",
        ]),
        ("workbench", variant) => {
            if variant != "empty" {
                required.push("workbench.document");
                if matches!(
                    variant,
                    "plugins" | "server-plugins" | "server-many-plugins"
                ) {
                    required.push("workbench.plugins");
                } else {
                    required.push("workbench.project");
                }
            }
            match variant {
                "terminal" => required.push("workbench.terminal"),
                "server-console" | "server-metrics" => {
                    required.extend(["server.console", "server.divider", "server.metrics"])
                }
                "logs" | "server-many-logs" => required.extend(["workbench.logs", "logs.search"]),
                "settings" => required.extend([
                    "workbench.settings",
                    "settings.search",
                    "settings.footer.cancel",
                    "settings.footer.apply",
                ]),
                "search" => required.push("workbench.search"),
                "menu" => required.push("workbench.menu"),
                "switcher" => required.push("workbench.switcher"),
                _ => {}
            }
        }
        _ => {}
    }
    Some(required)
}

fn expected_dialog_title(run: &CaseRun) -> Option<Key> {
    Some(match (run.case.as_str(), run.variant.as_str()) {
        ("settings", _) => Key::SettingsTitle,
        ("run.jvm" | "run.program" | "run.java", _) => Key::RunSettingsTitle,
        ("project.manager", "add" | "filled") => Key::ProjectAddRootTitle,
        ("project.manager", "relink") => Key::ProjectRootRelink,
        ("project.manager", "remove") => Key::ProjectRootRemove,
        ("project.manager", _) => Key::ProjectsTitle,
        ("dialog.name", _) => Key::ProjectRenameFileTitle,
        ("dialog.delete", "uncertain") => Key::ProjectDeleteUncertainTitle,
        ("dialog.move", "uncertain") => Key::ProjectMoveUncertainTitle,
        ("dialog.undo", "uncertain") => Key::ProjectUndoUncertainTitle,
        ("dialog.delete", _) => Key::ProjectDeleteTitle,
        ("dialog.move", _) => Key::ProjectMoveTitle,
        ("dialog.undo", _) => Key::ProjectUndoTitle,
        ("dialog.import", _) => Key::ProjectImportConflictTitle,
        ("dialog.large", _) => Key::LargeTextTitle,
        ("dialog.terminal", _) => Key::TerminalConfirmWindowTitle,
        ("dialog.save", _) => Key::EditorFlushTitle,
        ("materials", _) => Key::MaterialsTitle,
        _ => return None,
    })
}

fn require_text(out: &mut Vec<Failure>, texts: &[Text], id: &str, key: Key) {
    let label = Localization::russian().text(key);
    if !texts
        .iter()
        .any(|text| text.text == label && fully_visible_text(text))
    {
        failure(out, "missing-text", id, label);
    }
}

fn scroll_text_parent(run: &CaseRun, key: Key) -> Option<ScrollParent> {
    match (run.case.as_str(), key) {
        ("materials", Key::MaterialsLoading | Key::MaterialsNoSource | Key::MaterialsEmpty) => {
            Some(ScrollParent::Materials)
        }
        _ => None,
    }
}

fn require_reachable_text(
    run: &CaseRun,
    rows: &[Observation],
    texts: &[Text],
    history: &History,
    out: &mut Vec<Failure>,
    id: &str,
    key: Key,
) {
    let Some(parent) = scroll_text_parent(run, key) else {
        require_text(out, texts, id, key);
        return;
    };
    let label = Localization::russian().text(key);
    let seen = |texts: &[Text], viewport: Option<Rect>| {
        texts.iter().any(|text| {
            text.text == label
                && fully_visible_text(text)
                && viewport
                    .is_none_or(|view| view.expand(1.).contains_rect(observe::rect(text.rect)))
        })
    };
    if !seen(texts, parent.viewport(rows))
        && !history.frames.iter().any(|frame| {
            parent
                .scrolling_viewport(&frame.rows)
                .is_some_and(|viewport| seen(&frame.texts, Some(viewport)))
        })
    {
        failure(out, "missing-text", id, label);
    }
}

fn material_sample(rows: &[Observation], texts: &[Text]) -> (bool, bool) {
    let Some(row) = rows.iter().find(|r| r.id == "materials.list") else {
        return (false, false);
    };
    let mut list = observe::rect(row.rect).intersect(observe::rect(row.clip));
    if let Some(body) = ScrollParent::Materials.viewport(rows) {
        list = list.intersect(body);
    }
    if !list.is_finite() || !list.is_positive() {
        return (false, false);
    }
    let moved = row.scroll.is_some_and(|state| {
        state.initial_y.is_finite()
            && state.offset_y.is_finite()
            && state.maximum_y.is_finite()
            && state.initial_y >= 0.
            && state.maximum_y > 1.
            && state.offset_y > state.initial_y + 1.
            && state.offset_y <= state.maximum_y + 1.
    });
    let material = texts.iter().any(|text| {
        text.text.starts_with("FIXTURE_MATERIAL_")
            && visible(
                observe::rect(text.rect),
                observe::rect(text.clip).intersect(list),
            )
    });
    (moved, material)
}

fn verify_material_scroll(
    rows: &[Observation],
    texts: &[Text],
    history: &History,
    out: &mut Vec<Failure>,
) {
    const ID: &str = "materials.list";
    let mut any_scroll = false;
    let mut any_visible_scrolled_row = false;
    for (sample_rows, sample_texts) in std::iter::once((rows, texts)).chain(
        history
            .frames
            .iter()
            .map(|frame| (frame.rows.as_slice(), frame.texts.as_slice())),
    ) {
        let (moved, material) = material_sample(sample_rows, sample_texts);
        any_scroll |= moved;
        any_visible_scrolled_row |= moved && material;
    }
    if !any_scroll {
        failure(
            out,
            "scroll-not-exercised",
            ID,
            "No positive actual inner scroll delta in any rendered frame",
        );
    }
    if !any_visible_scrolled_row {
        failure(
            out,
            "unreachable-content",
            ID,
            "No fixture material visible in a frame with actual list scrolling",
        );
    }
}

#[cfg(test)]
fn verify(run: &CaseRun, rows: &[Observation], texts: &[Text]) -> Vec<Failure> {
    verify_with_history(run, rows, texts, &History::default())
}

pub(super) fn verify_with_history(
    run: &CaseRun,
    rows: &[Observation],
    texts: &[Text],
    history: &History,
) -> Vec<Failure> {
    let mut out = Vec::new();
    let get = |id: &str| widget(rows, id);
    for r in rows {
        let a = observe::rect(r.rect);
        let clip = observe::rect(r.clip);
        // Scrollable content can extend above/below the viewport by design.
        // Horizontal overflow and clipping of fixed controls are still errors.
        let clipped = if r.vertical_scroll || scroll_parent(run, &r.id).is_some() {
            a.left() < clip.left() - 1. || a.right() > clip.right() + 1.
        } else {
            !clip.expand(1.).contains_rect(a)
        };
        if !a.is_finite() || !a.is_positive() || !clip.is_finite() || !clip.is_positive() || clipped
        {
            failure(
                &mut out,
                "clipping",
                &r.id,
                format!("{a:?} outside {clip:?}"),
            );
        }
    }
    if let Some((id, value)) = fixture::expected_search(run) {
        match get(id) {
            Some(rect) => {
                if let Some(text) = texts.iter().find(|t| {
                    // A long single-line TextEdit may intentionally clip
                    // horizontally. The exact galley text must still have
                    // visible pixels within its own clip and field, and
                    // its full vertical extent must fit there.
                    let text_rect = observe::rect(t.rect);
                    let clip = observe::rect(t.clip).intersect(rect);
                    t.text == value
                        && visible(text_rect, clip)
                        && text_rect.top() >= clip.top() - 1.
                        && text_rect.bottom() <= clip.bottom() + 1.
                }) {
                    let actual = observe::rect(text.rect).center().y;
                    let delta = (actual - rect.center().y).abs();
                    if delta > 2.5 {
                        failure(
                            &mut out,
                            "center-y",
                            id,
                            format!(
                                "text center {actual:.2}, field center {:.2}, delta {delta:.2}",
                                rect.center().y
                            ),
                        );
                    }
                } else {
                    failure(&mut out, "missing-text", id, value);
                }
            }
            None => failure(&mut out, "missing-widget", id, "No response recorded"),
        }
    }
    if let Some(required) = required_widgets(run) {
        for id in required {
            if !reached_widget(run, id, rows, history) {
                failure(
                    &mut out,
                    "missing-widget",
                    id,
                    "No visible response or region recorded",
                );
            }
        }
    } else {
        failure(&mut out, "unsupported-case", &run.case, &run.variant);
    }
    // Geometry observations alone are not proof that the view painted.
    if !texts
        .iter()
        .any(|text| visible(observe::rect(text.rect), observe::rect(text.clip)))
    {
        failure(
            &mut out,
            "empty-frame",
            &run.case,
            "No text was visibly painted",
        );
    }
    if let Some(title) = expected_dialog_title(run) {
        require_reachable_text(run, rows, texts, history, &mut out, &run.case, title);
    }
    match (run.case.as_str(), run.variant.as_str()) {
        ("materials", "scrolled") => verify_material_scroll(rows, texts, history, &mut out),
        ("materials", "loading") => require_reachable_text(
            run,
            rows,
            texts,
            history,
            &mut out,
            "materials.body",
            Key::MaterialsLoading,
        ),
        ("materials", "unavailable") => require_reachable_text(
            run,
            rows,
            texts,
            history,
            &mut out,
            "materials.body",
            Key::MaterialsNoSource,
        ),
        ("materials", "empty") => require_reachable_text(
            run,
            rows,
            texts,
            history,
            &mut out,
            "materials.body",
            Key::MaterialsEmpty,
        ),
        ("dialog.delete", "uncertain") => {
            require_text(&mut out, texts, "dialog.primary", Key::ProjectsClose)
        }
        ("dialog.save", "normal") => {
            require_text(&mut out, texts, "dialog.save", Key::EditorFlushPending)
        }
        ("dialog.save", "timeout") => {
            require_text(&mut out, texts, "dialog.save", Key::EditorFlushTimeout)
        }
        ("project.manager", "busy") => {
            require_text(&mut out, texts, "project.manager", Key::ProjectsLoading)
        }
        ("project.manager", "error") => {
            require_text(&mut out, texts, "project.manager", Key::ProjectStorageError)
        }
        ("workbench", "server-console" | "server-metrics") => {
            for key in [
                Key::ServerTitle,
                Key::ServerMetricsTitle,
                Key::ServerMetricsRam,
                Key::ServerMetricsCpu,
                Key::ServerMetricsUptime,
            ] {
                require_text(&mut out, texts, "server.metrics", key);
            }
            if run.variant == "server-metrics"
                && !texts
                    .iter()
                    .any(|t| t.text == "01:02:03" && fully_visible_text(t))
            {
                failure(&mut out, "missing-text", "server.metrics", "01:02:03");
            }
        }
        ("workbench", "terminal") => {
            require_text(&mut out, texts, "workbench.terminal", Key::TerminalTitle)
        }
        ("workbench", "settings") => {
            require_text(&mut out, texts, "workbench.settings", Key::SettingsTitle)
        }
        _ => {}
    }
    if run.case == "workbench" && matches!(run.variant.as_str(), "empty" | "plugins") {
        let t = crate::localization::Localization::russian();
        let key = if run.variant == "empty" {
            crate::localization::Key::EditorNoProject
        } else {
            crate::localization::Key::PluginsEmpty
        };
        let label = t.text(key);
        if let Some(text) = texts.iter().find(|text| text.text == label) {
            if !observe::rect(text.clip)
                .expand(1.)
                .contains_rect(observe::rect(text.rect))
            {
                failure(
                    &mut out,
                    "clipped-empty-message",
                    "workbench.empty-message",
                    label,
                );
            }
        } else {
            failure(&mut out, "missing-text", "workbench.empty-message", label);
        }
    }
    if run.case == "workbench" && run.variant == "switcher" {
        let title = crate::localization::Localization::russian()
            .text(crate::localization::Key::SwitcherTitle);
        if !texts
            .iter()
            .any(|text| text.text == title && fully_visible_text(text))
        {
            failure(&mut out, "missing-popup", "workbench.switcher", title);
        }
    }
    if run.case == "workbench"
        && run.viewport == "compact"
        && get("workbench.editor").is_some_and(|rect| rect.width() < 140.)
    {
        failure(
            &mut out,
            "editor-width",
            "workbench.editor",
            "Editor too narrow for use",
        );
    }
    if run.case == "settings" {
        let ids = [
            "dialog.primary",
            "settings.footer.cancel",
            "settings.footer.apply",
        ];
        let rects: Vec<_> = ids.iter().filter_map(|id| get(id)).collect();
        for pair in rects.windows(2) {
            if (pair[0].width() - pair[1].width()).abs() > 1.
                || (pair[0].height() - pair[1].height()).abs() > 1.
            {
                failure(
                    &mut out,
                    "equal-size",
                    "settings.footer",
                    format!("{pair:?}"),
                );
            }
            if pair[0].intersects(pair[1]) {
                failure(&mut out, "overlap", "settings.footer", format!("{pair:?}"));
            }
        }
    }
    if let (Some(ok), Some(cancel)) = (get("dialog.primary"), get("run.footer.cancel"))
        && ((ok.width() - cancel.width()).abs() > 1. || (ok.height() - cancel.height()).abs() > 1.)
    {
        failure(
            &mut out,
            "equal-size",
            "run.footer",
            format!("{ok:?} {cancel:?}"),
        );
    }
    if let (Some(a), Some(b)) = (get("chrome.project"), get("chrome.project.logo")) {
        let dx = b.left() - a.left();
        let dy = b.top() - a.top();
        if (dx - dy).abs() > 1. || (a.center().y - b.center().y).abs() > 1. {
            failure(
                &mut out,
                "balanced-inset",
                "chrome.project.logo",
                format!("left {dx:.2}, top {dy:.2}"),
            );
        }
    }
    if let (Some(toolbar), Some(editor), Some(logo)) = (
        get("workbench.toolbar"),
        get("workbench.editor"),
        get("chrome.project.logo"),
    ) {
        let top = logo.top() - toolbar.top();
        let bottom = editor.top() - logo.bottom();
        if (top - bottom).abs() > 0.01 {
            failure(
                &mut out,
                "balanced-vertical-inset",
                "workbench.toolbar",
                format!("сверху {top:.2}, снизу {bottom:.2}"),
            );
        }
    }
    if let (Some(roots), Some(window)) = (get("chrome.roots"), get("chrome.window-controls"))
        && roots.right() > window.left() + 0.01
    {
        failure(
            &mut out,
            "overlap",
            "chrome.roots",
            "Root controls overlap window controls",
        );
    }
    if let (Some(title), Some(build)) = (get("run.header.title"), get("run.header.build"))
        && (title.right() > build.left() + 0.1 || (title.center().y - build.center().y).abs() > 1.)
    {
        failure(
            &mut out,
            "layout",
            "run.header.build",
            "Build badge must follow the title on the same row",
        );
    }
    if run.case == "run.java" {
        if let (Some(combo), Some(refresh), Some(path)) = (
            get("run.java.combo"),
            get("run.java.refresh"),
            get("run.java.path"),
        ) && (combo.right() > refresh.left() + 0.1
            || (combo.top() - refresh.top()).abs() > 1.
            || (combo.bottom() - refresh.bottom()).abs() > 1.
            || (refresh.width() - refresh.height()).abs() > 1.
            || path.top() < refresh.bottom() - 0.1)
        {
            failure(
                &mut out,
                "layout",
                "run.java.refresh",
                "Refresh must be square and share the Java selector's row",
            );
        }
        let ids = ["run.java.path", "run.java.add", "run.java.browse"];
        let overlap = std::iter::once(rows)
            .chain(history.frames.iter().map(|frame| frame.rows.as_slice()))
            .find_map(|sample| {
                let rects: Vec<_> = ids.iter().filter_map(|id| widget(sample, id)).collect();
                for (i, a) in rects.iter().enumerate() {
                    for b in &rects[i + 1..] {
                        if a.intersects(*b) {
                            return Some((*a, *b));
                        }
                    }
                }
                None
            });
        if let Some((a, b)) = overlap {
            failure(
                &mut out,
                "overlap",
                "run.java.path-row",
                format!("{a:?} {b:?}"),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: &str, rect: [f32; 4]) -> Observation {
        Observation {
            id: id.into(),
            rect,
            clip: [0., 0., 500., 300.],
            enabled: true,
            focused: false,
            hovered: false,
            vertical_scroll: false,
            scroll: None,
        }
    }
    #[test]
    fn shifted_project_logo_is_a_failure_but_centered_one_passes() {
        let run = CaseRun {
            case: "chrome".into(),
            variant: "normal".into(),
            dpi: 110,
            viewport: "normal".into(),
            size_override: None,
        };
        let mut rows = vec![
            row("chrome.project", [40., 10., 140., 40.]),
            row("chrome.project.logo", [40., 13.5, 63., 36.5]),
        ];
        assert!(
            verify(&run, &rows, &[])
                .iter()
                .any(|f| f.rule == "balanced-inset")
        );
        rows[1].rect = [43.5, 13.5, 66.5, 36.5];
        let texts = [painted("UI Lab", [80., 16., 128., 30.])];
        assert!(verify(&run, &rows, &texts).is_empty());
    }
    #[test]
    fn miscentered_search_is_detected_from_painted_text() {
        let run = CaseRun {
            case: "logs".into(),
            variant: "normal".into(),
            dpi: 110,
            viewport: "normal".into(),
            size_override: None,
        };
        let widgets = [row("logs.search", [10., 10., 240., 34.])];
        let value = fixture::expected_search(&run).unwrap().1;
        let mut texts = [Text {
            text: value.into(),
            rect: [16., 10., 170., 24.],
            clip: [10., 10., 240., 34.],
        }];
        assert!(
            verify(&run, &widgets, &texts)
                .iter()
                .any(|f| f.rule == "center-y")
        );
        texts[0].rect = [16., 15., 170., 29.];
        assert!(verify(&run, &widgets, &texts).is_empty());
    }

    #[test]
    fn singleline_search_allows_horizontal_but_not_invisible_or_vertical_clipping() {
        let run = case("logs", "normal");
        let widgets = [row("logs.search", [10., 10., 240., 34.])];
        let mut texts = [Text {
            text: fixture::expected_search(&run).unwrap().1.into(),
            rect: [16., 15., 400., 29.],
            clip: [10., 10., 240., 34.],
        }];
        assert!(verify(&run, &widgets, &texts).is_empty());

        let missing = |texts: &[Text]| {
            verify(&run, &widgets, texts)
                .iter()
                .any(|f| f.rule == "missing-text")
        };
        // The text overlaps its own clip, but not the search response.
        texts[0].clip = [250., 10., 400., 34.];
        assert!(missing(&texts));
        // Fully horizontal clipping within the field is not visibility.
        texts[0].rect = [260., 15., 400., 29.];
        texts[0].clip = [10., 10., 240., 34.];
        assert!(missing(&texts));
        // The vertical extent remains an invariant even if the center fits.
        texts[0].rect = [16., 15., 400., 29.];
        texts[0].clip = [10., 18., 240., 26.];
        assert!(missing(&texts));
    }

    fn case(case: &str, variant: &str) -> CaseRun {
        CaseRun {
            case: case.into(),
            variant: variant.into(),
            dpi: 110,
            viewport: "normal".into(),
            size_override: None,
        }
    }

    fn painted(label: &str, rect: [f32; 4]) -> Text {
        Text {
            text: label.into(),
            rect,
            clip: [0., 0., 500., 300.],
        }
    }

    #[test]
    fn every_manifest_variant_rejects_an_empty_capture() {
        let entries: Vec<serde_json::Value> =
            serde_json::from_str(super::super::registry::MANIFEST).unwrap();
        for entry in entries {
            for variant in entry["variants"].as_array().unwrap() {
                let run = case(entry["id"].as_str().unwrap(), variant.as_str().unwrap());
                assert!(run.validate());
                let failures = verify(&run, &[], &[]);
                assert!(
                    failures.iter().any(|f| f.rule == "missing-widget"),
                    "missing required controls for {run:?}: {failures:?}"
                );
            }
        }
    }

    #[test]
    fn workbench_cannot_pass_with_another_panel_or_only_layout_rects() {
        let run = case("workbench", "plugins");
        let rows: Vec<_> = required_widgets(&run)
            .unwrap()
            .iter()
            .filter(|&&id| id != "workbench.plugins")
            .map(|id| row(id, [10., 20., 200., 40.]))
            .collect();
        let texts = [painted(
            Localization::russian().text(Key::PluginsEmpty),
            [12., 22., 198., 36.],
        )];
        assert!(verify(&run, &rows, &texts).iter().any(|failure| {
            failure.rule == "missing-widget" && failure.element == "workbench.plugins"
        }));
    }

    #[test]
    fn required_scroll_geometry_must_intersect_its_clip() {
        let run = case("run.jvm", "normal");
        let mut rows: Vec<_> = required_widgets(&run)
            .unwrap()
            .iter()
            .map(|id| row(id, [12., 20., 170., 44.]))
            .collect();
        let hidden = rows.iter_mut().find(|r| r.id == "run.jvm.initial").unwrap();
        hidden.vertical_scroll = true;
        hidden.rect = [12., 320., 170., 344.];
        assert!(verify(&run, &rows, &[]).iter().any(|failure| {
            failure.rule == "missing-widget" && failure.element == "run.jvm.initial"
        }));
    }

    #[test]
    fn material_rows_before_wheel_or_a_fake_empty_range_are_not_scroll_success() {
        let run = case("materials", "scrolled");
        let mut rows = vec![
            row("materials.body", [10., 10., 480., 250.]),
            row("materials.close", [300., 260., 470., 290.]),
            row("materials.list", [15., 80., 470., 240.]),
        ];
        let texts = [
            painted(
                Localization::russian().text(Key::MaterialsTitle),
                [20., 10., 180., 28.],
            ),
            painted("FIXTURE_MATERIAL_030", [20., 100., 160., 120.]),
        ];
        let absent_or_unmoved = |rows: &[Observation]| {
            verify(&run, rows, &texts)
                .iter()
                .any(|failure| failure.rule == "scroll-not-exercised")
        };
        assert!(absent_or_unmoved(&rows));
        for (initial_y, offset_y, maximum_y) in [(0., 0., 300.), (20., 20., 300.), (0., 100., 0.)] {
            rows[2].scroll = Some(observe::ScrollObservation {
                initial_y,
                offset_y,
                maximum_y,
            });
            assert!(absent_or_unmoved(&rows));
        }
        rows[2].scroll = Some(observe::ScrollObservation {
            initial_y: 0.,
            offset_y: 100.,
            maximum_y: 300.,
        });
        assert!(verify(&run, &rows, &texts).is_empty());
        // После прокрутки заголовок каталога обязан остаться видимым.
        assert!(
            verify(&run, &rows, &texts[1..])
                .iter()
                .any(|failure| failure.rule == "missing-text")
        );
        let off_list = [
            painted(
                Localization::russian().text(Key::MaterialsTitle),
                [20., 10., 180., 28.],
            ),
            painted("FIXTURE_MATERIAL_000", [15., 20., 160., 45.]),
        ];
        assert!(
            verify(&run, &rows, &off_list)
                .iter()
                .any(|f| f.rule == "unreachable-content")
        );
    }

    #[test]
    fn only_scrollable_controls_can_use_real_prior_frame_reachability() {
        let run = case("run.jvm", "normal");
        let mut final_rows: Vec<_> = required_widgets(&run)
            .unwrap()
            .iter()
            .map(|id| row(id, [20., 260., 120., 284.]))
            .collect();
        final_rows[1].rect = [260., 260., 360., 284.];
        let mut body = row("run.body", [0., 0., 500., 200.]);
        body.scroll = Some(observe::ScrollObservation {
            initial_y: 0.,
            offset_y: 0.,
            maximum_y: 200.,
        });
        let mut first = row("run.jvm.initial", [20., 74., 120., 98.]);
        let mut second = row("run.jvm.maximum", [20., 110., 120., 134.]);
        first.vertical_scroll = true;
        second.vertical_scroll = true;
        let title = [painted(
            Localization::russian().text(Key::RunSettingsTitle),
            [20., 10., 180., 28.],
        )];
        let mut history = History::default();
        // Candidate controls in the frame but below its real scroll clip.
        let mut hidden = first.clone();
        hidden.rect = [20., 240., 120., 264.];
        history.record(&[body.clone(), hidden, second.clone()], &title);
        final_rows.retain(|row| !matches!(row.id.as_str(), "run.jvm.initial" | "run.jvm.maximum"));
        let missing_initial = |history: &History| {
            verify_with_history(&run, &final_rows, &title, history)
                .iter()
                .any(|f| f.rule == "missing-widget" && f.element == "run.jvm.initial")
        };
        assert!(missing_initial(&history));
        history.record(
            &[
                body,
                first,
                second,
                row("dialog.primary", [10., 220., 110., 244.]),
            ],
            &title,
        );
        assert!(!missing_initial(&history));
        final_rows.retain(|row| row.id != "dialog.primary");
        assert!(
            verify_with_history(&run, &final_rows, &title, &history)
                .iter()
                .any(|f| f.rule == "missing-widget" && f.element == "dialog.primary")
        );
    }

    #[test]
    fn material_scroll_and_visible_row_must_be_observed_in_one_frame() {
        let run = case("materials", "scrolled");
        let mut body = row("materials.body", [10., 10., 480., 250.]);
        body.scroll = Some(observe::ScrollObservation {
            initial_y: 0.,
            offset_y: 80.,
            maximum_y: 100.,
        });
        let mut list = row("materials.list", [15., 80., 470., 240.]);
        list.scroll = Some(observe::ScrollObservation {
            initial_y: 0.,
            offset_y: 0.,
            maximum_y: 300.,
        });
        let texts = [
            painted(
                Localization::russian().text(Key::MaterialsTitle),
                [20., 10., 180., 28.],
            ),
            painted("FIXTURE_MATERIAL_030", [20., 100., 160., 120.]),
        ];
        let mut history = History::default();
        history.record(&[body.clone(), list.clone()], &texts);
        let actual = observe::ScrollObservation {
            initial_y: 0.,
            offset_y: 100.,
            maximum_y: 300.,
        };
        list.scroll = Some(actual);
        history.record(&[body.clone(), list.clone()], &[]);
        let final_rows = [
            body.clone(),
            row("materials.close", [300., 260., 470., 290.]),
        ];
        assert!(
            verify_with_history(&run, &final_rows, &texts, &history)
                .iter()
                .any(|f| f.rule == "unreachable-content")
        );
        history.record(&[body, list], &texts);
        assert!(
            !verify_with_history(&run, &final_rows, &texts, &history)
                .iter()
                .any(|f| f.rule == "unreachable-content" || f.rule == "scroll-not-exercised")
        );
    }
}
