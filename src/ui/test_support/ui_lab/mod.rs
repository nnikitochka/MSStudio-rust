//! UI Lab is compiled only into the test executable, never the app.
mod check;
mod compare;
mod crop;
mod fixture;
pub(in crate::ui) mod observe;
mod registry;
mod render;

use eframe::egui;
use registry::{CaseRun, Request};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Serialize)]
struct CaseReport {
    request: CaseRun,
    pixels_per_point: f32,
    resolution: [u32; 2],
    geometry: &'static str,
    visual: &'static str,
    failures: Vec<check::Failure>,
    elapsed_ms: u128,
    cursor_icon: String,
    difference: Option<compare::Difference>,
    crop: Option<crop::Crop>,
    png: Option<String>,
    layout: String,
}
#[derive(Serialize)]
struct LayoutReport {
    widgets: Vec<observe::Observation>,
    texts: Vec<observe::Text>,
    paint: Vec<observe::Primitive>,
    interactive: Vec<observe::Primitive>,
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    fs::write(
        path,
        serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

fn run_case(
    run: &CaseRun,
    dir: &Path,
    mut renderer: Option<&mut render::Renderer>,
    element: Option<&str>,
    region: Option<[f32; 4]>,
) -> Result<CaseReport, String> {
    let start = Instant::now();
    let ctx = egui::Context::default();
    let mut studio = fixture::prepare(&ctx, run);
    let scale = f32::from(run.dpi) / 100.;
    ctx.set_zoom_factor(scale);
    let size = run.size();
    let mut last = None;
    let mut hover = None;
    let hover_id = match run.variant.as_str() {
        "scrolled" => Some("materials.body"),
        "tooltip" => Some("chrome.project"),
        "hover-search" => Some(if run.case == "settings" {
            "settings.search"
        } else {
            "logs.search"
        }),
        _ => None,
    };
    let frames = if hover_id.is_some() { 8 } else { 4 };
    fs::create_dir(dir).map_err(|e| e.to_string())?;
    for index in 0..frames {
        let mut events = if index == 3 && hover_id.is_some() {
            hover
                .map(|pos| vec![egui::Event::PointerMoved(pos)])
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if run.case == "materials"
            && run.variant == "scrolled"
            && index == 4
            && let Some(pos) = hover
        {
            events.push(egui::Event::PointerMoved(pos));
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -600.),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            });
        }
        if index == 0 && run.case == "workbench" && run.variant == "switcher" {
            events.insert(0, egui::Event::ModifiersChanged(egui::Modifiers::CTRL));
        }
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(size[0] as f32, size[1] as f32) / scale,
                )),
                focused: true,
                time: Some(f64::from(index) * 0.25),
                events,
                ..Default::default()
            },
            |ui| {
                // Extra layout passes may occur within one frame. Observe only the
                // most recent real pass and not the sizing pass of a modal.
                observe::begin(ui.ctx());
                fixture::draw(&mut studio, ui, run);
            },
        );
        let widgets = observe::take(&ctx);
        if let Some(id) = hover_id {
            hover = widgets
                .iter()
                .find(|r| r.id == id)
                .map(|r| observe::rect(r.rect).center())
                .or(hover);
        }
        if let Some(renderer) = renderer.as_deref_mut() {
            renderer.upload(&output.textures_delta);
            if index + 1 < frames {
                renderer.finish_frame(&output.textures_delta);
            }
        }
        last = Some((output, widgets));
    }
    let (mut output, widgets) = last.unwrap();
    let ppp = output.pixels_per_point;
    let cursor_icon = format!("{:?}", output.platform_output.cursor_icon);
    let texts = observe::texts(&output.shapes);
    let mut failures = check::verify(run, &widgets, &texts);
    if (ppp - scale).abs() > 0.001 {
        failures.push(check::Failure {
            rule: "dpi",
            element: "viewport".into(),
            detail: format!("expected {scale}, actual {ppp}"),
        });
    }
    if run.variant == "hover-search" && output.platform_output.cursor_icon != egui::CursorIcon::Text
    {
        failures.push(check::Failure {
            rule: "cursor",
            element: "search".into(),
            detail: format!("expected Text; actual {cursor_icon}"),
        });
    }
    let screen = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(size[0] as f32, size[1] as f32) / ppp,
    );
    let paint = observe::primitives(&output.shapes, screen);
    let interactive = observe::interactive(&ctx, screen);
    let selection = crop::select(element, region, &widgets, &paint, &interactive, screen);
    // Always keep the catalog even if the requested element was not visible.
    write_json(
        &dir.join("layout.json"),
        &LayoutReport {
            widgets,
            texts,
            paint,
            interactive,
        },
    )?;
    let selection = selection?;
    let png = if let Some(renderer) = renderer {
        let result = renderer.capture(&ctx, output, size, &dir.join("actual.png"));
        renderer.reset();
        result?;
        Some("actual.png".into())
    } else {
        output.textures_delta.clear();
        None
    };
    let report = CaseReport {
        request: run.clone(),
        pixels_per_point: ppp,
        resolution: size,
        geometry: if failures.is_empty() {
            "pass"
        } else {
            "failed"
        },
        visual: if png.is_some() {
            "review_required"
        } else {
            "not_rendered"
        },
        failures,
        elapsed_ms: start.elapsed().as_millis(),
        cursor_icon,
        difference: None,
        crop: selection
            .map(|r| crop::write(dir, r, ppp, size))
            .transpose()?,
        png,
        layout: "layout.json".into(),
    };
    write_json(&dir.join("checks.json"), &report)?;
    Ok(report)
}

fn validated_request() -> Result<(PathBuf, Request), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ui-lab");
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = PathBuf::from(
        std::env::var_os("MSSTUDIO_UI_LAB_REQUEST")
            .ok_or("Use tools/ui-lab.py to create a request")?,
    );
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let dir = path.parent().ok_or("Invalid request")?;
    if dir.parent() != Some(root.as_path())
        || path.file_name().and_then(|n| n.to_str()) != Some("request.json")
    {
        return Err("Request outside target/ui-lab/<run>/request.json".into());
    }
    if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 65536 {
        return Err("Request too large".into());
    }
    let request: Request =
        serde_json::from_slice(&fs::read(path.clone()).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let mut names = HashSet::new();
    if request.schema != 1
        || request.cases.is_empty()
        || request.cases.len() > 64
        || ((request.element.is_some() || request.region.is_some())
            && (!request.render || request.cases.len() != 1))
        || (request.element.is_some() && request.region.is_some())
        || request.element.as_ref().is_some_and(|id| id.len() > 160)
        || request
            .cases
            .iter()
            .any(|r| !r.validate() || !names.insert(r.directory()))
    {
        return Err("Unknown/duplicate case or invalid batch size".into());
    }
    Ok((dir.to_path_buf(), request))
}

#[test]
#[ignore = "explicit UI Lab request generated by tools/ui-lab.py"]
fn dispatch() {
    let (dir, request) = validated_request().expect("valid UI Lab request");
    let start = Instant::now();
    let mut renderer = request
        .render
        .then(|| render::Renderer::new().expect("offscreen WGPU initialization"));
    let signature = renderer.as_ref().map(render::Renderer::signature);
    let baseline = request.against.as_ref().map(|id| {
        assert!(request.render, "Reference comparison requires render");
        let root = dir.parent().unwrap();
        let base = compare::reference(root, id).expect("valid reference");
        assert_ne!(base, dir, "cannot compare against current run");
        let summary = base.join("summary.json");
        assert!(
            fs::metadata(&summary).unwrap().len() < 256 * 1024,
            "reference summary too large"
        );
        let meta: serde_json::Value = serde_json::from_slice(&fs::read(summary).unwrap()).unwrap();
        assert_eq!(
            meta["signature"].as_str(),
            signature.as_deref(),
            "incompatible reference environment"
        );
        (base, meta)
    });
    let mut reports = Vec::new();
    for run in &request.cases {
        let current = dir.join(run.directory());
        let mut result = run_case(
            run,
            &current,
            renderer.as_mut(),
            request.element.as_deref(),
            request.region,
        )
        .unwrap_or_else(|e| panic!("{}: {e}", run.directory()));
        if let Some((base, meta)) = &baseline {
            let compatible = meta["cases"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    serde_json::from_value::<CaseRun>(row["request"].clone())
                        .ok()
                        .as_ref()
                        == Some(run)
                        && row["png"].as_str() == Some("actual.png")
                })
            });
            assert!(
                compatible,
                "reference has no matching scene {}",
                run.directory()
            );
            let reference = base.join(run.directory()).canonicalize().unwrap();
            assert_eq!(
                reference.parent(),
                Some(base.as_path()),
                "reference scene outside run"
            );
            let difference =
                compare::compare(&current, &reference, run.size()).expect("compatible PNG");
            result.visual = if difference.changed_pixels == 0 {
                "identical_to_reference"
            } else {
                "changed_review_required"
            };
            result.difference = Some(difference);
            write_json(&current.join("checks.json"), &result).unwrap();
        }
        reports.push(result);
    }
    let failed = reports.iter().filter(|r| r.geometry != "pass").count();
    let changed = reports
        .iter()
        .filter(|r| r.visual == "changed_review_required")
        .count();
    write_json(&dir.join("summary.json"),&serde_json::json!({
        "schema":1,"status":if failed>0{"failed"}else if changed>0{"review_required"}else{"pass"},"rendered":request.render,
        "signature":signature,"against":request.against,"changed":changed,
        "backend":renderer.as_ref().map(|r|&r.backend),"adapter":renderer.as_ref().map(|r|&r.adapter),
        "elapsed_ms":start.elapsed().as_millis(),"cases":reports,"failed":failed
    })).unwrap();
    assert_eq!(
        failed, 0,
        "UI Lab reported layout failures; inspect summary.json"
    );
}
