//! Headless Egui tests observe geometry, paint commands and input, not GPU pixels.

use eframe::egui::{Context, FullOutput, RawInput, Ui};

pub(super) trait HeadlessContextExt {
    fn run_headless_ui(&self, input: RawInput, run_ui: impl FnMut(&mut Ui)) -> FullOutput;
}

impl HeadlessContextExt for Context {
    fn run_headless_ui(&self, input: RawInput, run_ui: impl FnMut(&mut Ui)) -> FullOutput {
        let mut output = self.run_ui(input, run_ui);
        // В этих тестах нет GPU-интеграции, которая потребляет обновления
        // текстур. Явно освобождаем только их, сохраняя геометрию, команды
        // рисования и platform_output для существующих проверок.
        output.textures_delta.clear();
        output
    }
}

#[test]
fn headless_frame_discards_texture_uploads_but_preserves_paint_commands() {
    let raw = Context::default().run_ui(RawInput::default(), |ui| {
        ui.label("Texture fixture");
    });
    let had_texture_delta = !raw.textures_delta.is_empty();
    raw.drop_without_applying_deltas();
    assert!(had_texture_delta);

    let frame = Context::default().run_headless_ui(RawInput::default(), |ui| {
        ui.label("Texture fixture");
    });
    assert!(frame.textures_delta.is_empty());
    assert!(!frame.shapes.is_empty());
}

// The visual lab is available only in the test binary.
pub(in crate::ui) mod ui_lab;
