//! Необязательные значки Nerd Font только при фактическом PUA-выводе
//! терминала. Никакой загрузки шрифтов при открытии приложения.
use eframe::egui::{
    Context, FontData, FontFamily, FontId,
    epaint::text::{FontInsert, FontPriority, FontTweak, InsertFontFamily},
};
use msstudio::terminal::Screen;
use std::{
    cell::RefCell,
    sync::mpsc::{self, Receiver, TryRecvError},
};

mod discovery;
use discovery::installed_font;

const FAMILY: &str = "terminal-installed-nerd";

pub(super) fn private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

#[derive(Default)]
pub(super) struct NerdFont {
    state: RefCell<State>,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Loading(Receiver<Option<FontData>>),
    Inserted(FontFamily),
    Ready(FontFamily),
    Missing,
}

impl NerdFont {
    pub(super) fn request_if_needed(&self, context: &Context, screen: &Screen) {
        let mut state = self.state.borrow_mut();
        if !matches!(*state, State::Idle) || !screen.cells.iter().any(|c| private_use(c.character))
        {
            return;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let context = context.clone();
        *state = if std::thread::Builder::new()
            .name("msstudio-nerd-font".into())
            .spawn(move || {
                let data = installed_font().map(|bytes| {
                    FontData::from_owned(bytes).tweak(FontTweak {
                        subpixel_binning: Some(false),
                        ..Default::default()
                    })
                });
                if sender.send(data).is_ok() {
                    context.request_repaint();
                }
            })
            .is_ok()
        {
            State::Loading(receiver)
        } else {
            State::Missing
        };
    }

    pub(super) fn font(&self, context: &Context, size: f32) -> Option<FontId> {
        let mut state = self.state.borrow_mut();
        if let State::Loading(receiver) = &*state {
            *state = match receiver.try_recv() {
                Ok(Some(data)) => {
                    // Только UI меняет определения шрифтов. Поток чтения не
                    // может вставить семейство между снимком и применением настроек.
                    let family = FontFamily::Name(FAMILY.into());
                    context.add_font(FontInsert::new(
                        FAMILY,
                        data,
                        vec![InsertFontFamily {
                            family: family.clone(),
                            priority: FontPriority::Highest,
                        }],
                    ));
                    context.request_repaint();
                    State::Inserted(family)
                }
                Ok(None) | Err(TryRecvError::Disconnected) => State::Missing,
                Err(TryRecvError::Empty) => return None,
            };
        }
        if let State::Inserted(family) = &*state
            && context.fonts(|fonts| fonts.definitions().families.contains_key(family))
        {
            *state = State::Ready(family.clone());
        }
        match &*state {
            State::Ready(family) => Some(FontId::new(size, family.clone())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an installed Nerd Font; no download"]
    fn installed_nerd_font_renders_powerline_icons() {
        use crate::ui::test_support::HeadlessContextExt;
        let context = Context::default();
        context.add_font(FontInsert::new(
            FAMILY,
            FontData::from_owned(installed_font().expect("installed Nerd Font")),
            vec![InsertFontFamily {
                family: FontFamily::Name(FAMILY.into()),
                priority: FontPriority::Highest,
            }],
        ));
        context
            .run_headless_ui(eframe::egui::RawInput::default(), |ui| {
                let font = FontId::new(13., FontFamily::Name(FAMILY.into()));
                assert!(
                    ui.ctx()
                        .fonts_mut(|fonts| fonts.has_glyphs(&font, "\u{e0b0}\u{f07c}\u{f120}"))
                );
            })
            .drop_without_applying_deltas();
    }

    #[test]
    fn ordinary_terminal_output_never_starts_discovery() {
        use msstudio::terminal::{CellView, Flags, Mode, RGB};
        let black = RGB { r: 0, g: 0, b: 0 };
        let screen = Screen {
            columns: 4,
            rows: 1,
            mode: Mode::NONE,
            scroll_offset: 0,
            history_size: 0,
            selection_line: None,
            background: black,
            cursor: None,
            cells: ['A', 'я', '🦊', ' ']
                .into_iter()
                .enumerate()
                .map(|(column, character)| CellView {
                    row: 0,
                    column,
                    character,
                    combining: vec![],
                    foreground: black,
                    background: black,
                    flags: Flags::empty(),
                })
                .collect(),
            links: vec![],
        };
        let nerd = NerdFont::default();
        for _ in 0..3 {
            nerd.request_if_needed(&Context::default(), &screen);
            assert!(matches!(*nerd.state.borrow(), State::Idle));
        }
    }

    #[test]
    fn only_private_use_characters_request_optional_font() {
        assert!(private_use('\u{e0b0}'));
        assert!(private_use('\u{f0001}'));
        assert!(!private_use('я'));
        assert!(!private_use('A'));
        assert!(!private_use('🦊'));
    }
}
