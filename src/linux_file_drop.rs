//! XDND захватывает указатель в приложении-источнике: winit не обязательно
//! получает CursorMoved и не передаёт координаты из XdndPosition.

use std::sync::OnceLock;

use eframe::egui::{Context, Pos2, pos2};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use x11_dl::xlib::Xlib;

pub(crate) fn position(ctx: &Context, frame: &eframe::Frame) -> Option<Pos2> {
    let RawWindowHandle::Xlib(window) = frame.window_handle().ok()?.as_raw() else {
        return None;
    };
    let RawDisplayHandle::Xlib(display) = frame.display_handle().ok()?.as_raw() else {
        return None;
    };
    static XLIB: OnceLock<Option<Xlib>> = OnceLock::new();
    let xlib = XLIB.get_or_init(|| Xlib::open().ok()).as_ref()?;
    let (mut root, mut child, mut root_x, mut root_y, mut x, mut y, mut mask) =
        (0, 0, 0, 0, 0, 0, 0);
    // Оба handle заимствованы у живого окна eframe на UI-потоке; Xlib
    // заполняет только переданные локальные выходные параметры.
    let same_screen = unsafe {
        (xlib.XQueryPointer)(
            display.display?.as_ptr().cast(),
            window.window,
            &mut root,
            &mut child,
            &mut root_x,
            &mut root_y,
            &mut x,
            &mut y,
            &mut mask,
        )
    };
    (same_screen != 0).then(|| {
        pos2(
            x as f32 / ctx.pixels_per_point(),
            y as f32 / ctx.pixels_per_point(),
        )
    })
}
