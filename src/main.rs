#![cfg_attr(
    all(windows, not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

mod directory_picker;
#[cfg(target_os = "linux")]
mod linux_file_drop;
#[cfg(target_os = "linux")]
mod linux_graphics;
use msstudio_app::{localization, presentation, project_io, session_io, workspace};
mod platform_open;

mod theme;
mod ui;
#[cfg(target_os = "linux")]
mod wayland_file_drop;

use eframe::egui;
use localization::{Key, Localization};
#[cfg(target_os = "linux")]
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use ui::Studio;

fn main() -> eframe::Result {
    let localization = Localization::russian();
    let smoke = std::env::args_os().any(|arg| arg == "--smoke");
    let empty_window = std::env::args_os().any(|arg| arg == "--empty-window");
    let diagnostics = smoke || std::env::args_os().any(|arg| arg == "--gpu-info");
    #[cfg(all(windows, not(debug_assertions), not(test)))]
    if diagnostics {
        // Релизное GUI-приложение не открывает лишнюю консоль. Диагностика
        // при запуске из shell использует родительскую; перенаправленные
        // stderr handles остаются без изменений.
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::Console::{
                ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE,
            },
        };
        // SAFETY: проверяем стандартный handle текущего процесса; AttachConsole
        // не сохраняет указатели и при отсутствии консоли просто возвращает отказ.
        unsafe {
            let stderr = GetStdHandle(STD_ERROR_HANDLE);
            if stderr.is_null() || stderr == INVALID_HANDLE_VALUE {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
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

    #[cfg(target_os = "linux")]
    if std::env::args_os().any(|arg| arg == "--x11") {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            builder.with_x11();
        }));
    }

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

    #[cfg(target_os = "linux")]
    let graphics = linux_graphics::Startup::new(&mut options);

    let result = eframe::run_native(
        localization.text(Key::WindowTitle),
        options,
        Box::new(|context| {
            #[cfg(windows)]
            if let Some(window) = context.winit_window() {
                use egui_winit::winit::platform::windows::{CornerPreference, WindowExtWindows};
                // Тень окна без рамки сдвигает клиентскую область winit на 1 px.
                // DXGI растягивает кадр по вертикали, размывая текст и линии.
                window.set_undecorated_shadow(false);
                // Native DWM rounding, with the system deciding when it is appropriate.
                window.set_corner_preference(CornerPreference::Round);
            }
            #[cfg(target_os = "linux")]
            graphics.mark_app_started();
            if diagnostics && let Some(render_state) = &context.wgpu_render_state {
                let info = render_state.adapter.get_info();
                eprintln!("WGPU_ADAPTER={}", info.name);
                eprintln!("WGPU_BACKEND={:?}", info.backend);
                eprintln!("WGPU_DRIVER={} {}", info.driver, info.driver_info);
                eprintln!("EDITOR_BACKEND=custom");
            }
            #[cfg(target_os = "linux")]
            let wayland_handles = context
                .display_handle()
                .ok()
                .zip(context.window_handle().ok())
                .and_then(
                    |(display, window)| match (display.as_raw(), window.as_raw()) {
                        (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) => {
                            Some((display.display, window.surface))
                        }
                        _ => None,
                    },
                );
            Ok(Box::new(Studio::new(
                &context.egui_ctx,
                localization,
                smoke,
                empty_window,
                diagnostics,
                #[cfg(target_os = "linux")]
                wayland_handles,
            )))
        }),
    );
    if let Err(error) = &result {
        #[cfg(target_os = "linux")]
        graphics.retry_opengl(error, localization);
        eprintln!("{}: {error}", localization.text(Key::WindowError));
    }
    result
}
