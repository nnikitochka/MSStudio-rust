//! Необязательные значки Nerd Font только при фактическом PUA-выводе
//! терминала. Никакой загрузки шрифтов при открытии приложения.
use eframe::egui::{
    Context, FontData, FontFamily, FontId,
    epaint::text::{FontInsert, FontPriority, FontTweak, InsertFontFamily},
};
use msstudio::terminal::Screen;
use std::{
    cell::OnceCell,
    ffi::{OsStr, OsString},
    fs::OpenOptions,
    io::Read,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT},
    System::SystemInformation::GetWindowsDirectoryW,
};

const FAMILY: &str = "terminal-installed-nerd";
const LIMIT: u64 = 5 * 1024 * 1024;
const LOADING: u8 = 0;
const INSERTED: u8 = 1;
const MISSING: u8 = 2;
const READY: u8 = 3;

pub(super) fn private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

fn system_fonts() -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    // SAFETY: буфер жив и передаётся точная ёмкость.
    let len = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    (len > 0 && len < buffer.len())
        .then(|| PathBuf::from(OsString::from_wide(&buffer[..len])).join("Fonts"))
}

fn read_font(path: &Path) -> Option<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.len() > LIMIT
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= LIMIT && bytes.starts_with(&[0, 1, 0, 0])).then_some(bytes)
}

fn installed_font() -> Option<Vec<u8>> {
    let user = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("Microsoft/Windows/Fonts"));
    let system = system_fonts();
    // Известные имена обычных локальных установок. Нет обхода диска и скачивания.
    for name in [
        "JetBrainsMonoNLNerdFontMono-Regular.ttf",
        "JetBrainsMonoNerdFontMono-Regular.ttf",
        "JetBrainsMonoNLNerdFont-Regular.ttf",
        "JetBrainsMonoNerdFont-Regular.ttf",
        "CaskaydiaCoveNerdFontMono-Regular.ttf",
        "MesloLGMNerdFontMono-Regular.ttf",
    ] {
        for directory in [user.as_ref(), system.as_ref()].into_iter().flatten() {
            if let Some(bytes) = read_font(&directory.join(OsStr::new(name))) {
                return Some(bytes);
            }
        }
    }
    None
}

#[derive(Default)]
pub(super) struct NerdFont {
    state: OnceCell<Arc<AtomicU8>>,
}

impl NerdFont {
    pub(super) fn request_if_needed(&self, context: &Context, screen: &Screen) {
        if self.state.get().is_some() || !screen.cells.iter().any(|c| private_use(c.character)) {
            return;
        }
        let state = Arc::new(AtomicU8::new(LOADING));
        let _ = self.state.set(state.clone());
        let context = context.clone();
        let worker = state.clone();
        if std::thread::Builder::new()
            .name("msstudio-nerd-font".into())
            .spawn(move || {
                if let Some(bytes) = installed_font() {
                    let data = FontData::from_owned(bytes).tweak(FontTweak {
                        subpixel_binning: Some(false),
                        ..Default::default()
                    });
                    context.add_font(FontInsert::new(
                        FAMILY,
                        data,
                        vec![InsertFontFamily {
                            family: FontFamily::Name(FAMILY.into()),
                            priority: FontPriority::Highest,
                        }],
                    ));
                    worker.store(INSERTED, Ordering::Release);
                    context.request_repaint();
                } else {
                    worker.store(MISSING, Ordering::Release);
                }
            })
            .is_err()
        {
            state.store(MISSING, Ordering::Release);
        }
    }

    pub(super) fn font(&self, context: &Context, size: f32) -> Option<FontId> {
        let state = self.state.get()?;
        let family = FontFamily::Name(FAMILY.into());
        if state.load(Ordering::Acquire) == INSERTED
            && context.fonts_mut(|fonts| fonts.families().contains(&family))
        {
            state.store(READY, Ordering::Release);
        }
        (state.load(Ordering::Acquire) == READY).then(|| FontId::new(size, family))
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
    fn only_private_use_characters_request_optional_font() {
        assert!(private_use('\u{e0b0}'));
        assert!(private_use('\u{f0001}'));
        assert!(!private_use('я'));
        assert!(!private_use('A'));
        assert!(!private_use('🦊'));
    }
}
