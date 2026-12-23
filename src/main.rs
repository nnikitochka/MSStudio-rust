mod localization;
mod presentation;
mod project_io;
mod session_io;
mod theme;
mod ui;
mod workspace;

use eframe::egui;
use localization::{Key, Localization};
use ui::Studio;

fn main() -> eframe::Result {
    let localization = Localization::russian();
    let smoke = std::env::args().any(|arg| arg == "--smoke");
    let empty_window = std::env::args().any(|arg| arg == "--empty-window");
    let diagnostics = smoke || std::env::args().any(|arg| arg == "--gpu-info");
    let mut options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_title(localization.text(Key::WindowTitle))
            .with_app_id("io.msstudio.desktop")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([680.0, 420.0])
            .with_resizable(true)
            .with_decorations(false),
        ..Default::default()
    };

    // Для IDE важнее экономный GPU-аллокатор, чем пиковая пропускная способность.
    // Остальные параметры адаптера и устройства остаются стандартными eframe.
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        let descriptor = setup.device_descriptor.clone();
        setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut device = descriptor(adapter);
            device.memory_hints = eframe::wgpu::MemoryHints::MemoryUsage;
            device
        });
    }

    let result = eframe::run_native(
        localization.text(Key::WindowTitle),
        options,
        Box::new(move |context| {
            if diagnostics && let Some(render_state) = &context.wgpu_render_state {
                let info = render_state.adapter.get_info();
                eprintln!("WGPU_ADAPTER={}", info.name);
                eprintln!("WGPU_BACKEND={:?}", info.backend);
                eprintln!("WGPU_DRIVER={} {}", info.driver, info.driver_info);
            }
            Ok(Box::new(Studio::new(
                &context.egui_ctx,
                localization,
                smoke,
                empty_window,
                diagnostics,
            )))
        }),
    );
    if let Err(error) = &result {
        eprintln!("{}: {error}", localization.text(Key::WindowError));
    }
    result
}
