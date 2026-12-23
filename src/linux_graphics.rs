//! Политика запуска графики Linux, отдельная от интерфейса и состояния проекта.

use std::{cell::Cell, os::unix::process::CommandExt, process::Command};

use eframe::{Error, NativeOptions, egui_wgpu::WgpuSetup, wgpu::Backends};

use crate::localization::{Key, Localization};

const BACKEND_OVERRIDE: &str = "WGPU_BACKEND";

pub(super) struct Startup {
    automatic_vulkan: bool,
    app_started: Cell<bool>,
}

impl Startup {
    pub(super) fn new(options: &mut NativeOptions) -> Self {
        Self::configure(options, std::env::var_os(BACKEND_OVERRIDE).is_some())
    }

    fn configure(options: &mut NativeOptions, explicit_backend: bool) -> Self {
        let automatic_vulkan = if !explicit_backend
            && let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup
        {
            // Не инициализируем EGL/GL параллельно с Vulkan на штатном запуске.
            setup.instance_descriptor.backends = Backends::VULKAN;
            true
        } else {
            false
        };
        Self {
            automatic_vulkan,
            app_started: Cell::new(false),
        }
    }

    pub(super) fn mark_app_started(&self) {
        self.app_started.set(true);
    }

    fn can_retry(&self, error: &Error) -> bool {
        self.automatic_vulkan && !self.app_started.get() && matches!(error, Error::Wgpu(_))
    }

    pub(super) fn retry_opengl(&self, error: &Error, localization: Localization) {
        if !self.can_retry(error) {
            return;
        }

        eprintln!("{}: {error}", localization.text(Key::VulkanFallback));

        // Заменяем тот же процесс и запускаем тот же бинарник, даже если его
        // путь переименовали. Отпускаем ресурсы Vulkan и не переиспользуем loop.
        // Явный backend в новом процессе исключает повторную попытку.
        let mut args = std::env::args_os();
        let mut command = Command::new("/proc/self/exe");
        if let Some(argv0) = args.next() {
            command.arg0(argv0);
        }
        let exec_error = command.args(args).env(BACKEND_OVERRIDE, "gl").exec();
        eprintln!(
            "{}: {exec_error}",
            localization.text(Key::VulkanFallbackExecError)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui_wgpu::WgpuError;

    fn backends(options: &mut NativeOptions) -> &mut Backends {
        let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup else {
            panic!("по умолчанию eframe создаёт WGPU instance");
        };
        &mut setup.instance_descriptor.backends
    }

    #[test]
    fn only_automatic_startup_restricts_backends_to_vulkan() {
        let mut options = NativeOptions::default();
        for explicit in [Backends::GL, Backends::empty()] {
            *backends(&mut options) = explicit;
            let startup = Startup::configure(&mut options, true);
            assert!(!startup.automatic_vulkan);
            assert_eq!(*backends(&mut options), explicit);
        }

        let startup = Startup::configure(&mut options, false);
        assert!(startup.automatic_vulkan);
        assert_eq!(*backends(&mut options), Backends::VULKAN);
    }

    #[test]
    fn only_initial_automatic_gpu_failure_allows_a_retry() {
        let mut options = NativeOptions::default();
        let graphics_error = Error::Wgpu(WgpuError::NoSurfaceFormatsAvailable);
        let app_error = Error::AppCreation("тестовая ошибка".into());

        let explicit = Startup::configure(&mut options, true);
        assert!(!explicit.can_retry(&graphics_error));

        let automatic = Startup::configure(&mut options, false);
        assert!(!automatic.can_retry(&app_error));
        assert!(automatic.can_retry(&graphics_error));
        automatic.mark_app_started();
        assert!(!automatic.can_retry(&graphics_error));
    }
}
