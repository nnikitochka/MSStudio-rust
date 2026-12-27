//! Чтение системного текстового буфера только по явной команде меню.
use std::cell::{Cell, RefCell};

use egui_winit::clipboard::Clipboard;
use raw_window_handle::RawDisplayHandle;

#[derive(Default)]
pub(super) struct Reader {
    clipboard: RefCell<Option<Clipboard>>,
    display: Cell<Option<RawDisplayHandle>>,
}

impl Reader {
    pub fn set_display(&self, display: Option<RawDisplayHandle>) {
        if self.display.replace(display) != display {
            self.clipboard.borrow_mut().take();
        }
    }

    pub fn text(&self) -> Option<String> {
        let display = self.display.get()?;
        // SAFETY: eframe владеет дескриптором до завершения Studio;
        // объект буфера используется только в потоке интерфейса.
        self.clipboard
            .borrow_mut()
            .get_or_insert_with(|| unsafe { Clipboard::new(Some(display)) })
            .get()
            .filter(|text| !text.is_empty())
    }
}
