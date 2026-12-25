//! Immutable, already projected read-only log page. Only the worker builds it.
use msstudio::{
    projects::LogPage,
    text_colors::{FormatPolicy, Span, parse},
};
use std::{borrow::Cow, sync::Arc};

#[derive(Clone, Debug)]
pub(crate) struct DisplayLogPage {
    /// Offsets and totals are always from the original stored document, not
    /// the potentially shorter display projection.
    pub offset: u64,
    pub next: Option<u64>,
    pub total: u64,
    pub visible: Arc<str>,
    pub styles: Option<Arc<[Span]>>,
    pub lossy: bool,
    pub limited: bool,
}

impl From<LogPage> for DisplayLogPage {
    fn from(page: LogPage) -> Self {
        let parsed = parse(&page.text, FormatPolicy::LOGS);
        let visible = match parsed.text {
            Cow::Borrowed(_) => page.text.clone(),
            Cow::Owned(text) => Arc::from(text),
        };
        Self {
            offset: page.offset,
            next: page.next,
            total: page.total,
            visible,
            styles: (!parsed.spans.is_empty()).then(|| Arc::from(parsed.spans)),
            lossy: page.lossy,
            limited: parsed.limited,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio::text_colors::{Color, Style};

    #[test]
    fn one_worker_projection_preserves_raw_offsets_and_plain_arc_identity() {
        let raw: Arc<str> = "raw \tтекст\n".into();
        let page = DisplayLogPage::from(LogPage {
            offset: 100,
            next: Some(200),
            total: 250,
            text: raw.clone(),
            lossy: false,
        });
        assert!(Arc::ptr_eq(&page.visible, &raw));
        assert!(page.styles.is_none());
        let raw: Arc<str> = "&aA§rБ\x1b[31mC\x1b[0m\n".into();
        let page = DisplayLogPage::from(LogPage {
            offset: 500,
            next: Some(700),
            total: 800,
            text: raw.clone(),
            lossy: false,
        });
        assert_eq!(&*page.visible, "AБC\n");
        assert_eq!(&*raw, "&aA§rБ\x1b[31mC\x1b[0m\n");
        assert_eq!((page.offset, page.next, page.total), (500, Some(700), 800));
        let spans = page.styles.as_deref().unwrap();
        assert_eq!(spans[0].range, 0..1);
        assert_eq!(spans[0].style.foreground, Some(Color::Rgb([85, 255, 85])));
        assert_eq!(spans[1].range, 1..3);
        assert_eq!(spans[1].style, Style::default());
        assert!(!page.limited);
    }
}
