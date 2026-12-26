use super::{
    fixture,
    observe::{self, Observation, Text},
    registry::CaseRun,
};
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

pub fn verify(run: &CaseRun, rows: &[Observation], texts: &[Text]) -> Vec<Failure> {
    let mut out = Vec::new();
    let get = |id: &str| {
        rows.iter()
            .find(|r| r.id == id)
            .map(|r| observe::rect(r.rect))
    };
    for r in rows {
        let a = observe::rect(r.rect);
        let clip = observe::rect(r.clip);
        // Scrollable content can extend above/below the viewport by design.
        // Horizontal overflow and clipping of fixed controls are still errors.
        let clipped = if r.vertical_scroll {
            a.left() < clip.left() - 1. || a.right() > clip.right() + 1.
        } else {
            !clip.expand(1.).contains_rect(a)
        };
        if !a.is_finite() || !a.is_positive() || clipped {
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
                if let Some(text) = texts
                    .iter()
                    .find(|t| t.text == value && observe::rect(t.rect).intersects(rect))
                {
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
    let required: &[&str] = match run.case.as_str() {
        "settings" => &[
            "settings.search",
            "dialog.primary",
            "settings.footer.cancel",
            "settings.footer.apply",
        ],
        "logs" => &["logs.search"],
        "materials" => &["materials.body", "materials.close"],
        "project.manager"
            if matches!(run.variant.as_str(), "add" | "filled" | "relink" | "remove") =>
        {
            &["dialog.primary", "project.footer.close"]
        }
        "project.manager" => &["project.footer.close"],
        "run.jvm" if run.variant == "loading" => &["dialog.primary", "run.footer.cancel"],
        "run.jvm" => &[
            "dialog.primary",
            "run.footer.cancel",
            "run.jvm.initial",
            "run.jvm.maximum",
        ],
        "run.program" => &["dialog.primary", "run.footer.cancel"],
        "run.java" => &[
            "dialog.primary",
            "run.footer.cancel",
            "run.java.combo",
            "run.java.path",
            "run.java.add",
            "run.java.browse",
        ],
        "chrome" => &["chrome.project", "chrome.project.logo"],
        "workbench" => &[
            "workbench.toolbar",
            "workbench.editor",
            "workbench.status",
            "chrome.project",
        ],
        "dialog.move" | "dialog.undo" if run.variant == "uncertain" => &[],
        "dialog.delete" | "dialog.move" | "dialog.undo" | "dialog.large" | "dialog.terminal"
        | "dialog.name" => &["dialog.primary"],
        _ => &[],
    };
    for id in required {
        if get(id).is_none() {
            failure(&mut out, "missing-widget", id, "No response recorded");
        }
    }
    if run.case == "materials"
        && run.variant == "scrolled"
        && run.viewport == "compact"
        && !texts.iter().any(|text| {
            [
                "STONE",
                "DIAMOND_BLOCK",
                "OAK_PLANKS",
                "SAND",
                "WATER",
                "IRON_ORE",
                "AIR",
                "BEDROCK",
            ]
            .contains(&text.text.as_str())
        })
    {
        failure(
            &mut out,
            "unreachable-content",
            "materials.body",
            "No material row visible after scrolling",
        );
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
        if !texts.iter().any(|text| text.text == title) {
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
    if run.case == "run.java" {
        let ids = ["run.java.path", "run.java.add", "run.java.browse"];
        let rects: Vec<_> = ids.iter().filter_map(|id| get(id)).collect();
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                if a.intersects(*b) {
                    failure(
                        &mut out,
                        "overlap",
                        "run.java.path-row",
                        format!("{a:?} {b:?}"),
                    );
                }
            }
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
        assert!(verify(&run, &rows, &[]).is_empty());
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
}
