//! Continuous read-only view over one bounded, stamp-verified byte window.
//! No file access, speculative parsing, all-file index or scrolling timer.
use crate::{
    localization::Key,
    presentation::{Action, DisplayLogPage, LargePageAction, LogByteMap},
    theme::{Palette, metrics},
    ui::{
        editor::find,
        logs::{self, ReadOnlyPage, selection},
        scroll::{self, IslandScrollArea},
        widgets::color,
    },
    workspace::FileId,
};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Galley, Id, Layout, Margin, Rect, ScrollArea, Sense, Ui,
    Vec2, pos2,
    scroll_area::{ScrollBarVisibility, ScrollSource},
    text::CCursor,
    vec2,
};
use msstudio::projects::{LARGE_WINDOW_KEEP_BYTES, LARGE_WINDOW_KEEP_LINES, LargeTextPage};
use std::{
    ops::Range,
    sync::{Arc, Weak},
};

const CACHE: &str = "continuous-window-galley";
const NAV: &str = "continuous-window-nav";
const TRACK: f32 = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
const MIN_THUMB: f32 = 24.;
// Only exceptionally long physical lines receive soft wraps, without changing
// the galley's text or clipboard bytes. A cut in a giant line is not a newline.
const SOFT_WRAP_BYTES: usize = 2048;

#[derive(Clone, Copy)]
pub(super) struct Window<'a> {
    offset: u64,
    end: u64,
    total: u64,
    anchor: u64,
    seek: bool,
    text: &'a Arc<str>,
    styles: Option<&'a Arc<[msstudio::text_colors::Span]>>,
    map: Option<&'a Arc<LogByteMap>>,
    projected: bool,
}
impl<'a> From<&'a LargeTextPage> for Window<'a> {
    fn from(page: &'a LargeTextPage) -> Self {
        Self {
            offset: page.offset,
            end: page.end,
            total: page.total,
            anchor: page.anchor,
            seek: page.seek,
            text: &page.text,
            styles: None,
            map: None,
            projected: false,
        }
    }
}
impl<'a> From<&'a DisplayLogPage> for Window<'a> {
    fn from(page: &'a DisplayLogPage) -> Self {
        Self {
            offset: page.offset,
            end: page.end,
            total: page.total,
            anchor: page.anchor,
            seek: page.seek,
            text: &page.visible,
            styles: page.styles.as_ref(),
            map: page.map.as_ref(),
            projected: true,
        }
    }
}
impl Window<'_> {
    fn visible_at(&self, raw: u64) -> usize {
        let local = raw.saturating_sub(self.offset).min(self.end - self.offset) as usize;
        self.text.floor_char_boundary(
            self.map
                .map_or(local, |map| map.visible_at(local))
                .min(self.text.len()),
        )
    }
}
#[derive(Clone, Copy)]
pub(super) enum Target {
    Large(FileId),
    Log(u64),
}
impl Target {
    fn action(self, action: LargePageAction) -> Action {
        match self {
            Self::Large(id) => Action::PageLargeFile(id, action),
            Self::Log(id) => Action::PageLog(id, action),
        }
    }
}

#[derive(Clone)]
struct Cache {
    owner: Id,
    generation: u64,
    text: Arc<str>,
    start: u64,
    end: u64,
    styles: Option<Arc<[msstudio::text_colors::Span]>>,
    map: Option<Arc<LogByteMap>>,
    ppp: u32,
    wrap: u32,
    viewport_rows: usize,
    marks: Option<find::LogMarks>,
    galley: Arc<Galley>,
    rows: Arc<[u32]>,
}
fn same_arc<T: ?Sized>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}
fn same_marks(a: Option<&find::LogMarks>, b: Option<&find::LogMarks>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same(b),
        _ => false,
    }
}
/// One prefix byte per *visual* row of the bounded galley, built only when its
/// text/style/width changes. Character counts include the original LF/CRLF.
fn row_bytes(text: &str, galley: &Galley) -> Arc<[u32]> {
    let mut chars = text.char_indices().peekable();
    let mut rows = Vec::with_capacity(galley.rows.len() + 1);
    for row in &galley.rows {
        rows.push(
            u32::try_from(chars.peek().map_or(text.len(), |(i, _)| *i)).expect("bounded window"),
        );
        for _ in 0..row.char_count_including_newline().0 {
            chars.next();
        }
    }
    rows.push(u32::try_from(text.len()).expect("bounded window"));
    rows.into()
}
impl Cache {
    fn build(
        ui: &Ui,
        owner: Id,
        generation: u64,
        page: &Window<'_>,
        size: Vec2,
        marks: Option<find::LogMarks>,
        palette: &Palette,
    ) -> Self {
        let wrap_width = (size.x - 20.).max(80.);
        let viewport_rows = (size.y / metrics::EDITOR_LINE_HEIGHT).ceil().max(1.) as usize;
        let ppp = ui.pixels_per_point().to_bits();
        let id = Id::unique(CACHE);
        let prior = ui.ctx().data(|d| d.get_temp::<Self>(id));
        let previously_wrapped = prior.as_ref().is_some_and(|c| {
            c.owner == owner && c.generation == generation && c.wrap != f32::INFINITY.to_bits()
        });
        if let Some(cache) = prior.filter(|c| {
            c.owner == owner
                && c.generation == generation
                && c.start == page.offset
                && c.end == page.end
                && same_arc(c.styles.as_ref(), page.styles)
                && same_arc(c.map.as_ref(), page.map)
                && c.ppp == ppp
                && c.viewport_rows == viewport_rows
                && (c.wrap == f32::INFINITY.to_bits() || c.wrap == wrap_width.to_bits())
                && Arc::ptr_eq(&c.text, page.text)
                && same_marks(c.marks.as_ref(), marks.as_ref())
        }) {
            return cache;
        }
        // A fragment containing too many bytes in few physical rows must
        // still have continuous vertical extent; soft wrap only visually.
        let dense = page.end - page.offset > LARGE_WINDOW_KEEP_BYTES as u64
            && page
                .text
                .bytes()
                .filter(|b| *b == b'\n')
                .take(viewport_rows * 2 + 1)
                .count()
                <= viewport_rows * 2;
        let wrap = if previously_wrapped
            || dense
            || page
                .text
                .split('\n')
                .any(|line| line.len() >= SOFT_WRAP_BYTES)
        {
            wrap_width
        } else {
            f32::INFINITY
        };
        let mut job = logs::text::job(
            page.text,
            page.styles.map_or(&[][..], |v| v.as_ref()),
            marks.as_ref().map_or(&[][..], find::LogMarks::ranges),
            marks.as_ref().and_then(find::LogMarks::current),
            palette,
        );
        job.wrap.max_width = wrap;
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let rows = row_bytes(page.text, &galley);
        let cache = Self {
            owner,
            generation,
            text: page.text.clone(),
            start: page.offset,
            end: page.end,
            styles: page.styles.cloned(),
            map: page.map.cloned(),
            ppp,
            wrap: wrap.to_bits(),
            viewport_rows,
            marks,
            galley,
            rows,
        };
        ui.ctx().data_mut(|d| d.insert_temp(id, cache.clone()));
        cache
    }
    fn local_byte(&self, absolute: u64) -> usize {
        let raw = absolute
            .saturating_sub(self.start)
            .min(self.end - self.start) as usize;
        let byte = self.map.as_ref().map_or(raw, |map| map.visible_at(raw));
        self.text.floor_char_boundary(byte.min(self.text.len()))
    }
    fn raw_at(&self, visible: u32) -> u64 {
        let at = visible as usize;
        self.start + self.map.as_ref().map_or(at, |map| map.raw_at(at)) as u64
    }
    /// Find results address the displayed text, not the underlying raw file.
    fn visible_cursor(&self, visible: usize) -> CCursor {
        CCursor::new(self.text[..visible].chars().count())
    }
    fn row(&self, y: f32) -> usize {
        self.galley
            .rows
            .partition_point(|r| r.max_y() <= y)
            .min(self.galley.rows.len().saturating_sub(1))
    }
    fn at(&self, y: f32) -> (u64, f32) {
        if self.galley.rows.is_empty() || self.text.is_empty() {
            return (self.start, 0.);
        }
        let row = self.row(y);
        (
            if row == 0 {
                self.start
            } else {
                self.raw_at(self.rows[row])
            },
            y - self.galley.rows[row].min_y(),
        )
    }
    fn y_for(&self, absolute: u64, intra: f32) -> f32 {
        let local = self.local_byte(absolute);
        let row = self.rows[..self.rows.len().saturating_sub(1)]
            .partition_point(|&b| b as usize <= local)
            .saturating_sub(1);
        self.galley
            .rows
            .get(row)
            .map_or(0., |r| r.min_y() + intra.min((r.height() - 1.).max(0.)))
    }
    fn interval(&self, y: f32, height: f32) -> Range<u64> {
        if self.text.is_empty() || self.galley.rows.is_empty() {
            return self.start..self.end;
        }
        let first = self.row(y);
        let end = (self.row(y + height) + 1).min(self.rows.len() - 1);
        let start = if first == 0 {
            self.start
        } else {
            self.raw_at(self.rows[first])
        };
        let end = if end + 1 == self.rows.len() {
            self.end
        } else {
            self.raw_at(self.rows[end])
        };
        start..end
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ShiftKey {
    start: u64,
    end: u64,
    anchor: u64,
    keep_start: u64,
    keep_end: u64,
    forward: bool,
}
#[derive(Clone)]
struct Nav {
    owner: Id,
    generation: u64,
    seen: Option<Weak<str>>,
    start: u64,
    end: u64,
    offset: Vec2,
    anchor: u64,
    intra: f32,
    pending: f32,
    direction: i32,
    seek: Option<u64>,
    sent: Option<ShiftKey>,
    remembered: Option<(u64, u64, u64)>,
    vertical_grab: Option<f32>,
    thumb_target: Option<u64>,
    selection_lost: bool,
    was_loading: bool,
    horizontal_grab: Option<f32>,
}
impl Nav {
    fn new(owner: Id, generation: u64, page: &Window<'_>) -> Self {
        Self {
            owner,
            generation,
            seen: None,
            start: page.offset,
            end: page.end,
            offset: Vec2::ZERO,
            anchor: page.anchor,
            intra: 0.,
            pending: 0.,
            direction: 1,
            seek: None,
            sent: None,
            remembered: None,
            vertical_grab: None,
            thumb_target: None,
            selection_lost: false,
            was_loading: false,
            horizontal_grab: None,
        }
    }
    fn same_page(&self, page: &Window<'_>) -> bool {
        self.start == page.offset
            && self.end == page.end
            && self
                .seen
                .as_ref()
                .is_some_and(|seen| seen.ptr_eq(&Arc::downgrade(page.text)))
    }
    fn replace(&mut self, page: &Window<'_>, cache: &Cache, margin: Margin, maximum: Vec2) {
        if self.same_page(page) {
            return;
        }
        let initial = self.seen.is_none();
        if page.seek || initial || !(page.offset..=page.end).contains(&self.anchor) {
            // A seek aligns to a verified byte boundary in the returned window.
            self.anchor = page.anchor.clamp(page.offset, page.end);
            self.intra = 0.;
            if self.seek.is_none() {
                self.pending = 0.;
            }
            self.seek_y(page, cache, margin, maximum, self.anchor);
            self.seek = None;
        } else {
            self.offset.y = cache.y_for(self.anchor, self.intra) + f32::from(margin.top);
        }
        if self.start != page.offset || self.end != page.end {
            self.sent = None;
            self.remembered = None;
        }
        self.start = page.offset;
        self.end = page.end;
        self.seen = Some(Arc::downgrade(page.text));
        self.offset = self.offset.clamp(Vec2::ZERO, maximum);
    }
    /// Global seek is a vertical scroll, not a cursor reveal. An absolute
    /// byte can point inside a wide physical line; its column must not move X.
    fn seek_y(
        &mut self,
        page: &Window<'_>,
        cache: &Cache,
        margin: Margin,
        maximum: Vec2,
        byte: u64,
    ) {
        self.offset.y = if byte == page.total {
            maximum.y
        } else if byte == 0 {
            0.
        } else {
            (cache.y_for(byte, 0.) + f32::from(margin.top)).clamp(0., maximum.y)
        };
        self.offset.x = self.offset.x.clamp(0., maximum.x);
    }

    fn scroll_y(&mut self, delta: f32, limits: (f32, f32), max: f32, page: &Window<'_>) {
        if !delta.is_finite() {
            return;
        }
        if delta != 0. {
            self.direction = if delta > 0. { 1 } else { -1 };
            if self.pending.signum() != delta.signum() {
                self.pending = 0.;
            }
        }
        let desired = self.offset.y + self.pending + delta;
        self.offset.y = desired.clamp(limits.0, limits.1);
        let rest = desired - self.offset.y;
        self.pending = if rest < 0. && (page.offset > 0 || limits.0 > 0.)
            || rest > 0. && (page.end < page.total || limits.1 < max)
        {
            rest.clamp(-1_000_000., 1_000_000.)
        } else {
            0.
        };
    }
}
fn rgba(v: u32) -> Color32 {
    let [r, g, b, a] = v.to_be_bytes();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// One real global vertical track, and a conventional horizontal track only
/// for over-wide unwrapped rows. No local vertical page thumb is exposed.
fn thumb(
    ui: &Ui,
    track: Rect,
    id: Id,
    axis: usize,
    (fraction, portion): (f64, f64),
    grab: &mut Option<f32>,
    palette: &Palette,
) -> Option<f64> {
    if !track.is_positive() {
        *grab = None;
        return None;
    }
    let start = track.min[axis];
    let size = track.size()[axis];
    let len = ((size as f64 * portion.clamp(0., 1.)) as f32).clamp(MIN_THUMB.min(size), size);
    let travel = (size - len).max(0.);
    let near = start + (travel as f64 * fraction.clamp(0., 1.)) as f32;
    let mut handle = track;
    handle.min[axis] = near;
    handle.max[axis] = near + len;
    let rsp = ui.interact(track, id, Sense::click_and_drag());
    let hover = rsp.hovered() || rsp.is_pointer_button_down_on();
    if hover {
        ui.painter()
            .rect_filled(track, 3., rgba(palette.scroll_track_hover));
    }
    ui.painter().rect_filled(
        handle,
        4.,
        rgba(if hover {
            palette.scroll_thumb_hover
        } else {
            palette.scroll_thumb
        }),
    );
    let down = ui.input(|i| i.pointer.primary_down());
    let pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
    if ui.is_enabled()
        && let Some(pos) = rsp.interact_pointer_pos()
    {
        if pressed && rsp.is_pointer_button_down_on() {
            let inside = handle.contains(pos);
            *grab = Some(if inside { pos[axis] - near } else { len * 0.5 });
            if !inside {
                return Some(
                    ((pos[axis] - start - len * 0.5) / travel.max(1.)).clamp(0., 1.) as f64,
                );
            }
        }
        if rsp.clicked() {
            let offset = grab.take().unwrap_or(len * 0.5);
            if !handle.contains(pos) {
                return Some(((pos[axis] - start - offset) / travel.max(1.)).clamp(0., 1.) as f64);
            }
        }
        if down
            && rsp.dragged()
            && let Some(offset) = *grab
        {
            return Some(((pos[axis] - start - offset) / travel.max(1.)).clamp(0., 1.) as f64);
        }
    }
    if !down {
        *grab = None;
    }
    None
}
fn relative(page: &Window<'_>, absolute: u64) -> Option<u16> {
    u16::try_from(absolute.checked_sub(page.offset)?)
        .ok()
        .filter(|&b| u64::from(b) <= page.end - page.offset)
}
fn aligned(page: &Window<'_>, range: Range<u64>) -> Option<Range<u64>> {
    if page.map.is_some() {
        relative(page, range.start)?;
        relative(page, range.end)?;
        return Some(range);
    }
    let a = usize::from(relative(page, range.start)?);
    let b = usize::from(relative(page, range.end)?);
    let mut a = page.text.floor_char_boundary(a);
    let mut b = page.text.ceil_char_boundary(b);
    let bytes = page.text.as_bytes();
    if a > 0 && bytes.get(a - 1) == Some(&b'\r') && bytes.get(a) == Some(&b'\n') {
        a -= 1;
    }
    if b > 0 && bytes.get(b - 1) == Some(&b'\r') && bytes.get(b) == Some(&b'\n') {
        b += 1;
    }
    Some(page.offset + a as u64..page.offset + b as u64)
}
/// Keep the entire currently visible range and exact selection when possible.
/// If an active selection cannot fit the retained overlap, never silently clip
/// it or copy unrelated bytes: pause the crossing until the user clears it.
fn keep(
    page: &Window<'_>,
    visible: Range<u64>,
    selected: Option<Range<u64>>,
    anchor: u64,
    forward: bool,
) -> Option<Range<u64>> {
    let mut range = visible.start.min(anchor)..visible.end.max(anchor);
    if forward {
        range.end = page.end;
    } else {
        range.start = page.offset;
    }
    if let Some(sel) = selected {
        range.start = range.start.min(sel.start);
        range.end = range.end.max(sel.end);
    }
    let range = aligned(page, range)?;
    let text = page
        .text
        .get(page.visible_at(range.start)..page.visible_at(range.end))?;
    (range.end - range.start <= LARGE_WINDOW_KEEP_BYTES as u64
        && text
            .bytes()
            .filter(|b| *b == b'\n')
            .take(LARGE_WINDOW_KEEP_LINES + 1)
            .count()
            <= LARGE_WINDOW_KEEP_LINES)
        .then_some(range)
}
/// If an exceptionally large viewport fits more raw bytes than can be
/// retained in an overlap, an actual overscroll still advances through
/// the file. The next absolute window includes overlap; charge a viewport
/// of wheel debt (at least one row), so this never becomes an idle loop.
fn overflow_seek(page: &Window<'_>, debt: f32, height: f32) -> Option<(u64, f32)> {
    let step = height.max(metrics::EDITOR_LINE_HEIGHT);
    if debt > 0. && page.end < page.total {
        Some((page.end, (debt - step).max(0.)))
    } else if debt < 0. && page.offset > 0 {
        Some((page.offset - 1, (debt + step).min(0.)))
    } else {
        None
    }
}

#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    pub owner: Id,
    pub target: Target,
    pub generation: u64,
    pub page: Window<'a>,
    pub active: bool,
    pub loading: bool,
    pub failed: bool,
    pub seed: Option<&'a str>,
}
fn queue_seek(
    nav: &mut Nav,
    view: View<'_>,
    target: u64,
    cache: &Cache,
    (margin, max): (Margin, Vec2),
    ctx: &egui::Context,
    actions: &mut Vec<Action>,
) {
    let page = &view.page;
    let byte = target.min(page.total);
    if nav.seek == Some(byte) {
        return;
    }
    selection::stop_drag(ctx, view.owner);
    ctx.memory_mut(|m| m.request_focus(view.owner));
    if !view.active {
        actions.push(Action::FocusEditor);
    }
    nav.pending = 0.;
    nav.sent = None;
    if !view.loading
        && ((page.offset..page.end).contains(&byte) || byte == page.total && page.end == page.total)
    {
        nav.seek_y(page, cache, margin, max, byte);
        nav.seek = None;
    } else {
        nav.seek = Some(byte);
        actions.push(view.target.action(LargePageAction::Seek {
            generation: view.generation,
            byte,
            passive: false,
        }));
    }
}

pub(super) fn clear_galley(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Cache>(Id::unique(CACHE)));
}
pub(super) fn clear(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.remove::<Cache>(Id::unique(CACHE));
        d.remove::<Nav>(Id::unique(NAV));
    });
}

pub(super) fn show(
    studio: &super::Studio,
    ui: &mut Ui,
    body: Rect,
    view: View<'_>,
    actions: &mut Vec<Action>,
) -> bool {
    let View { owner, active, .. } = view;
    let page = &view.page;
    if !body.is_positive() {
        return false;
    }
    let palette = studio.palette;
    let widget = owner;
    let original_top = body.top();
    let (body, find) = find::render_log(
        ui,
        body,
        find::LogFindTarget {
            widget,
            text: page.text,
            editor_active: active,
            seed: view.seed,
            initial_byte: page.visible_at(page.anchor),
            loaded_scope: true,
        },
        studio.localization,
        palette,
    );
    // Find возвращает исходную геометрию при закрытии в этом же кадре.
    // Учитываем реальную полосу текущего owner, а не сохранённое состояние.
    let find_open = body.top() > original_top;
    if !body.is_positive() {
        return find_open;
    }
    let cache = Cache::build(
        ui,
        owner,
        view.generation,
        page,
        vec2((body.width() - TRACK).max(1.), body.height()),
        find.marks,
        palette,
    );
    let mut nav = ui
        .ctx()
        .data(|d| d.get_temp::<Nav>(Id::unique(NAV)))
        .filter(|n| n.owner == owner && n.generation == view.generation)
        .unwrap_or_else(|| Nav::new(owner, view.generation, page));
    let mut viewport = body.with_max_x((body.right() - TRACK).max(body.left()));
    let has_horizontal = cache.galley.size().x + 20. > viewport.width();
    if has_horizontal {
        viewport.max.y = (viewport.bottom() - TRACK).max(viewport.top());
    }
    if !viewport.is_positive() {
        return find_open;
    }
    let margin = Margin {
        top: if page.offset == 0 { 4 } else { 0 },
        bottom: if page.end == page.total {
            scroll::editor_bottom_inset(viewport.height())
        } else {
            0
        },
        left: 8,
        right: 12,
    };
    let max = (cache.galley.size()
        + vec2(
            f32::from(margin.left) + f32::from(margin.right),
            f32::from(margin.top) + f32::from(margin.bottom),
        )
        - viewport.size())
    .max(Vec2::ZERO);
    let replacing = !nav.same_page(page);
    if nav.was_loading
        && !view.loading
        && !replacing
        && nav.sent.is_some_and(|s| s.anchor != nav.anchor)
    {
        nav.sent = None;
    }
    nav.was_loading = view.loading;
    let readonly_owner = ReadOnlyPage {
        widget,
        offset: page.offset,
        visible: page.text,
        end: page.end,
        map: page.map.map(Arc::as_ref),
        projected: page.projected,
        editor_active: active,
        busy: false,
        generation: Some(view.generation),
    };
    if replacing && !selection::continuous_selection_survives(ui.ctx(), &readonly_owner) {
        nav.selection_lost = true;
    }
    nav.replace(page, &cache, margin, max);
    let enabled = ui.is_enabled() && !view.failed && !egui::Popup::is_any_open(ui.ctx());
    let global_body = body.intersect(ui.clip_rect());
    let wheel = if enabled && ui.rect_contains_pointer(global_body) {
        ui.input_mut(|input| {
            let delta = input.smooth_scroll_delta;
            input.smooth_scroll_delta = Vec2::ZERO;
            delta
        })
    } else {
        Vec2::ZERO
    };
    // A pending directional shift guarantees only the retained edge.
    let mut limits = (0., max.y);
    if view.loading
        && let Some(s) = nav
            .sent
            .filter(|s| s.start == page.offset && s.end == page.end)
    {
        if s.forward && s.keep_start > page.offset {
            limits.0 = (cache.y_for(s.keep_start, 0.) + f32::from(margin.top))
                .clamp(0., max.y)
                .min(nav.offset.y);
        } else if !s.forward && s.keep_end < page.end {
            limits.1 = (cache.y_for(s.keep_end, 0.) + f32::from(margin.top) - viewport.height())
                .clamp(0., max.y)
                .max(nav.offset.y);
        }
    }
    if nav.seek.is_some() {
        nav.pending = (nav.pending - wheel.y).clamp(-1_000_000., 1_000_000.);
    } else if wheel.y != 0. || nav.pending != 0. {
        nav.scroll_y(-wheel.y, limits, max.y, page);
    }
    if wheel != Vec2::ZERO
        || ui.input(|i| i.pointer.primary_pressed() || i.key_pressed(egui::Key::Escape))
    {
        nav.selection_lost = false;
    }
    nav.offset.x = (nav.offset.x - wheel.x).clamp(0., max.x);
    // Find remains strictly loaded-window scoped. Explicit match jumps are
    // exact source offsets, never global seeks or background whole-file work.
    let jumped = nav.seek.is_none() && find.jump.is_some();
    if let Some(range) = find.jump
        && jumped
        && page.text.is_char_boundary(range.start)
    {
        let point = cache
            .galley
            .pos_from_cursor(cache.visible_cursor(range.start))
            .center();
        nav.offset = vec2(
            (point.x - viewport.width() / 3.).max(0.),
            (point.y - viewport.height() / 3.).max(0.),
        )
        .min(max);
        nav.pending = 0.;
        nav.direction = 0;
    }
    // True document beginning/end, not just the loaded page's local EOF.
    if enabled && active && ui.ctx().memory(|m| m.has_focus(widget)) {
        let mut seek = None;
        ui.input_mut(|input| {
            input.events.retain(|event| {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                    && modifiers.command
                    && !modifiers.alt
                    && !modifiers.shift
                {
                    match key {
                        egui::Key::Home => seek = Some(0),
                        egui::Key::End => seek = Some(page.total),
                        _ => return true,
                    };
                    false
                } else {
                    true
                }
            })
        });
        if let Some(byte) = seek {
            // Explicit keyboard navigation to document endpoints (unlike a
            // vertical scrollbar gesture) intentionally returns to column 0.
            nav.offset.x = 0.;
            selection::clear(ui.ctx());
            queue_seek(
                &mut nav,
                view,
                byte,
                &cache,
                (margin, max),
                ui.ctx(),
                actions,
            );
        }
    }
    let visible = cache.interval(nav.offset.y - f32::from(margin.top), viewport.height());
    let portion = (visible.end - visible.start).max(1) as f64 / page.total.max(1) as f64;
    let current = if page.end == page.total && nav.offset.y >= max.y - 0.5 && nav.seek.is_none() {
        1.
    } else if let Some(byte) = nav.seek {
        byte as f64 / page.total.max(1) as f64
    } else {
        visible.start as f64 / page.total.max(1) as f64
    };
    let track = Rect::from_min_max(
        pos2(body.right() - metrics::SCROLLBAR_WIDTH, body.top()),
        pos2(body.right(), viewport.bottom()),
    );
    if enabled
        && let Some(f) = thumb(
            ui,
            track,
            owner.with("economic-global-bar"),
            1,
            (current, portion),
            &mut nav.vertical_grab,
            palette,
        )
    {
        let byte = (f * page.total as f64).round() as u64;
        if nav.thumb_target != Some(byte) {
            nav.thumb_target = Some(byte);
            queue_seek(
                &mut nav,
                view,
                byte,
                &cache,
                (margin, max),
                ui.ctx(),
                actions,
            );
        }
    } else if !enabled {
        let mut grab = None;
        ui.scope_builder(egui::UiBuilder::new().disabled(), |ui| {
            thumb(
                ui,
                track,
                owner.with("economic-global-bar"),
                1,
                (current, portion),
                &mut grab,
                palette,
            );
        });
    }
    if !ui.input(|i| i.pointer.primary_down()) {
        nav.thumb_target = None;
    }
    if has_horizontal {
        let track = Rect::from_min_max(
            pos2(viewport.left(), body.bottom() - metrics::SCROLLBAR_WIDTH),
            pos2(viewport.right(), body.bottom()),
        );
        if let Some(f) = thumb(
            ui,
            track,
            owner.with("economic-horizontal-bar"),
            0,
            (
                f64::from(nav.offset.x / max.x.max(1.)),
                f64::from(viewport.width() / (max.x + viewport.width())),
            ),
            &mut nav.horizontal_grab,
            palette,
        ) && enabled
        {
            selection::stop_drag(ui.ctx(), widget);
            nav.offset.x = (f * f64::from(max.x)) as f32;
        }
    }
    if nav.seek.is_some() || nav.sent.is_none() {
        limits = (0., max.y);
    }
    let (mut child, area) = scroll::section(
        ui,
        "economic-continuous",
        (owner, view.generation),
        viewport,
        Layout::top_down(Align::Min),
        ScrollArea::both()
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
            .scroll_source(ScrollSource::NONE)
            .auto_shrink([false, false])
            .min_scrolled_height(viewport.height().clamp(0., 64.))
            .content_margin(margin),
        Some(nav.offset),
    );
    let readonly = ReadOnlyPage {
        widget,
        offset: page.offset,
        visible: page.text,
        end: page.end,
        map: page.map.map(Arc::as_ref),
        projected: page.projected,
        editor_active: active,
        busy: !enabled || nav.seek.is_some(),
        generation: Some(view.generation),
    };
    let output = area
        .scroll_offset(nav.offset)
        .show_island_viewport(&mut child, |ui, vp| {
            selection::show(
                ui,
                vp,
                margin,
                &readonly,
                cache.galley.clone(),
                jumped,
                actions,
            )
        });
    let previous = nav.offset;
    nav.offset = output.state.clamped_offset().clamp(Vec2::ZERO, max);
    let clamped = nav.offset.y.clamp(limits.0, limits.1);
    if clamped != nav.offset.y {
        nav.pending = (nav.pending + nav.offset.y - clamped).clamp(-1_000_000., 1_000_000.);
        nav.offset.y = clamped;
    }
    if nav.offset.y != previous.y {
        nav.direction = if nav.offset.y > previous.y { 1 } else { -1 };
    }
    let (anchor, intra) = cache.at(nav.offset.y - f32::from(margin.top));
    nav.anchor = anchor;
    nav.intra = intra;
    let visible = cache.interval(nav.offset.y - f32::from(margin.top), viewport.height());
    let (selected, drag_direction) = selection::continuous_selection(ui.ctx(), &readonly);
    let direction = if nav.pending != 0. {
        if nav.pending > 0. { 1 } else { -1 }
    } else if drag_direction != 0 {
        drag_direction
    } else {
        nav.direction
    };
    let near = viewport.height().max(metrics::EDITOR_LINE_HEIGHT * 4.);
    let can_forward = page.end < page.total && max.y - nav.offset.y <= near;
    let can_back = page.offset > 0 && nav.offset.y <= near;
    let shift = if direction > 0 && can_forward {
        Some(true)
    } else if direction < 0 && can_back {
        Some(false)
    } else {
        None
    };
    let mut limited = false;
    if enabled && nav.seek.is_none() {
        let stamp = (page.offset, page.end, anchor);
        if nav.remembered != Some(stamp)
            && let (Some(window_len), Some(local)) =
                (relative(page, page.end), relative(page, anchor))
        {
            actions.push(view.target.action(LargePageAction::Remember {
                generation: view.generation,
                window_start: page.offset,
                window_len,
                anchor: local,
            }));
            nav.remembered = Some(stamp);
        }
        if let Some(forward) = shift {
            if let Some(keep) = keep(page, visible.clone(), selected.clone(), anchor, forward) {
                let request = ShiftKey {
                    start: page.offset,
                    end: page.end,
                    anchor,
                    keep_start: keep.start,
                    keep_end: keep.end,
                    forward,
                };
                if !view.loading
                    && nav.sent != Some(request)
                    && let (Some(window_len), Some(local), Some(keep_start), Some(keep_end)) = (
                        relative(page, page.end),
                        relative(page, anchor),
                        relative(page, keep.start),
                        relative(page, keep.end),
                    )
                {
                    actions.push(view.target.action(LargePageAction::Shift {
                        generation: view.generation,
                        window_start: page.offset,
                        window_len,
                        anchor: local,
                        keep_start,
                        keep_end,
                        forward,
                    }));
                    nav.sent = Some(request);
                }
            } else if selected.is_some() {
                limited = true;
                nav.pending = 0.;
            } else if !view.loading
                && drag_direction == 0
                && let Some((byte, remaining)) = overflow_seek(page, nav.pending, viewport.height())
            {
                // Very wide/tall view or a single unbroken fragment can
                // have no local scroll range and exceed the overlap cap.
                // Do not block a real wheel gesture or steal keyboard focus.
                nav.seek = Some(byte);
                nav.sent = None;
                nav.pending = remaining;
                actions.push(view.target.action(LargePageAction::Seek {
                    generation: view.generation,
                    byte,
                    passive: true,
                }));
            }
        }
    }
    // Contextual only: no permanent header, bytes counter or page controls.
    let whole = selected.as_ref().is_some_and(|r| {
        r.start == page.offset + page.map.map_or(0, |m| m.raw_at(0)) as u64 && r.end == page.end
    });
    if selected.is_some() {
        nav.selection_lost = false;
    }
    if limited || whole || nav.selection_lost {
        let label = studio.localization.text(if nav.selection_lost {
            Key::LargeTextSelectionLost
        } else if limited {
            Key::LargeTextSelectionLimit
        } else {
            Key::LargeTextSelectionScope
        });
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            FontId::proportional(metrics::BODY_SIZE),
            color(palette.secondary),
        );
        let size = galley.size();
        let rect = Rect::from_center_size(
            pos2(viewport.center().x, viewport.bottom() - size.y * 0.5 - 5.),
            size + vec2(12., 6.),
        )
        .intersect(viewport);
        ui.painter().rect_filled(rect, 4., color(palette.island));
        ui.painter_at(rect).text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(metrics::BODY_SIZE),
            color(palette.secondary),
        );
    }
    if ui.is_enabled() {
        ui.ctx().data_mut(|d| d.insert_temp(Id::unique(NAV), nav));
    }
    find_open
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page(offset: u64, text: &str, total: u64) -> LargeTextPage {
        LargeTextPage {
            offset,
            end: offset + text.len() as u64,
            total,
            text: Arc::from(text),
            anchor: offset,
            seek: false,
        }
    }
    #[test]
    fn vertical_seek_keeps_horizontal_offset_inside_and_between_windows() {
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let text = ("prefix ".to_owned() + &"x".repeat(180) + "\n").repeat(12);
            let owner = Id::unique("axis-independent");
            let first = page(0, &text, 50_000);
            let palette = &crate::theme::ISLAND_DARK;
            let make_cache = |p: &LargeTextPage| {
                Cache::build(ui, owner, 1, &p.into(), vec2(600., 100.), None, palette)
            };
            let margin = Margin::ZERO;
            let max = vec2(500., 120.);
            let mut nav = Nav::new(owner, 1, &(&first).into());
            let cache = make_cache(&first);
            nav.replace(&(&first).into(), &cache, margin, max);
            // Real same-window vertical thumb seek into the middle of a
            // wide row, not a cursor reveal or horizontal scroll.
            let mut actions = Vec::new();
            let view = View {
                owner,
                target: Target::Large(FileId::Commands),
                generation: 1,
                page: (&first).into(),
                active: true,
                loading: false,
                failed: false,
                seed: None,
            };
            let byte = text.find('\n').unwrap() as u64 + 81;
            assert!(
                cache
                    .galley
                    .pos_from_cursor(cache.visible_cursor(cache.local_byte(byte)))
                    .left()
                    > 0.
            );
            nav.offset.x = 0.;
            queue_seek(
                &mut nav,
                view,
                byte,
                &cache,
                (margin, max),
                &ctx,
                &mut actions,
            );
            assert_eq!(nav.offset.x, 0.);
            assert!(nav.offset.y > 0.);
            assert!(actions.is_empty());
            nav.offset.x = 137.;
            queue_seek(
                &mut nav,
                view,
                byte + 15,
                &cache,
                (margin, max),
                &ctx,
                &mut actions,
            );
            assert_eq!(nav.offset.x, 137.);
            // Actual asynchronous global seek and publication after I/O.
            queue_seek(
                &mut nav,
                view,
                10_083,
                &cache,
                (margin, max),
                &ctx,
                &mut actions,
            );
            assert!(matches!(
                actions.as_slice(),
                [Action::PageLargeFile(
                    _,
                    LargePageAction::Seek {
                        byte: 10_083,
                        passive: false,
                        ..
                    }
                )]
            ));
            let mut second = page(10_000, &text, first.total);
            second.anchor = 10_083;
            second.seek = true;
            nav.replace(&(&second).into(), &make_cache(&second), margin, max);
            assert_eq!(nav.offset.x, 137.);
            assert_eq!(nav.seek, None);
            // A passive contiguous replacement also preserves the column.
            nav.anchor = second.offset + 188;
            nav.intra = 5.;
            let third = page(10_000 + 188, &text, first.total);
            nav.replace(&(&third).into(), &make_cache(&third), margin, max);
            assert_eq!(nav.offset.x, 137.);
            // End seeks keep X except when actual horizontal extent shrinks.
            let mut last = page(first.total - text.len() as u64, &text, first.total);
            last.seek = true;
            last.anchor = first.total;
            nav.replace(&(&last).into(), &make_cache(&last), margin, max);
            assert_eq!(nav.offset, vec2(137., 120.));
            nav.seek_y(
                &(&last).into(),
                &make_cache(&last),
                margin,
                vec2(50., 120.),
                0,
            );
            assert_eq!(nav.offset, vec2(50., 0.));
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn wheel_residual_and_protected_reversal_are_preserved() {
        let p = page(100, "a\nb\nc\n", 1000);
        let mut nav = Nav::new(Id::unique("continuous-wheel"), 1, &(&p).into());
        nav.offset.y = 90.;
        nav.scroll_y(30., (0., 100.), 100., &(&p).into());
        assert_eq!((nav.offset.y, nav.pending), (100., 20.));
        nav.offset.y = 20.;
        nav.scroll_y(0., (0., 100.), 100., &(&p).into());
        assert_eq!((nav.offset.y, nav.pending), (40., 0.));
        nav.scroll_y(-50., (15., 100.), 100., &(&p).into());
        assert_eq!((nav.offset.y, nav.pending), (15., -25.));
        let eof = page(994, "a\nb\nc\n", 1000);
        nav.pending = 0.;
        nav.offset.y = 100.;
        nav.scroll_y(20., (0., 100.), 100., &(&eof).into());
        assert_eq!(nav.pending, 0.);
    }
    #[test]
    fn keep_retains_requested_edge_boundary_and_whole_selection() {
        let p = page(100, "aβ\r\nс\nxyz\n", 1000);
        let forward = keep(&(&p).into(), 103..107, Some(101..105), 103, true).unwrap();
        assert_eq!(forward, 101..p.end);
        let backward = keep(&(&p).into(), 103..107, None, 105, false).unwrap();
        assert_eq!(backward, 100..107);
        assert_eq!(aligned(&(&p).into(), 104..104).unwrap(), 103..105); // not between CR and LF
        let huge = page(100, &"x".repeat(LARGE_WINDOW_KEEP_BYTES + 1), 100000);
        assert!(keep(&(&huge).into(), 100..101, Some(100..huge.end), 100, true).is_none());
    }
    #[test]
    fn oversized_visible_interval_can_advance_on_wheel_only() {
        let huge = page(
            100_000,
            &"x".repeat(msstudio::projects::LARGE_WINDOW_BYTES),
            500_000,
        );
        assert!(
            keep(
                &(&huge).into(),
                huge.offset..huge.end,
                None,
                huge.offset,
                true
            )
            .is_none()
        );
        assert_eq!(overflow_seek(&(&huge).into(), 0., 1900.), None);
        assert_eq!(
            overflow_seek(&(&huge).into(), 30., 1900.),
            Some((huge.end, 0.))
        );
        assert_eq!(
            overflow_seek(&(&huge).into(), -4000., 1900.),
            Some((huge.offset - 1, -2100.))
        );
        let last = page(499_996, "tail", 500_000);
        assert_eq!(overflow_seek(&(&last).into(), 1., 1900.), None);
    }

    #[test]
    fn projected_log_rows_keep_raw_coordinates_even_when_color_codes_disappear() {
        use msstudio::projects::{LogWindow, LoggerProfile};
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let raw = b"&aFIRST\r\n\x1b[31mSECOND\nthird";
            let page = DisplayLogPage::from_window(
                LogWindow {
                    offset: 100,
                    end: 100 + raw.len() as u64,
                    total: 500,
                    anchor: 100,
                    seek: true,
                    context_start: 100,
                    context_starts_line: true,
                    bytes: raw.to_vec(),
                },
                Arc::new(LoggerProfile::fallback()),
            );
            assert_eq!(page.visible.as_ref(), "FIRST\r\nSECOND\nthird");
            let window = (&page).into();
            let cache = Cache::build(
                ui,
                Id::unique("mapped-rows"),
                1,
                &window,
                vec2(600., 100.),
                None,
                &crate::theme::ISLAND_DARK,
            );
            // Row 2 is addressed by raw 'SECOND', not by offset+visible byte 7.
            let row = cache.at(cache.galley.rows[1].min_y() + 1.).0;
            assert_eq!(
                row,
                100 + raw.windows(6).position(|w| w == b"SECOND").unwrap() as u64
            );
            assert_eq!(
                cache.visible_cursor(cache.local_byte(row)).index.0,
                "FIRST\r\n".chars().count()
            );
            let find = page.visible.find("SECOND").unwrap();
            let matched = cache.visible_cursor(find);
            let mistaken = cache.visible_cursor(cache.local_byte(page.offset + find as u64));
            assert_eq!(cache.galley.layout_from_cursor(matched).row, 1);
            assert_eq!(cache.galley.layout_from_cursor(mistaken).row, 0);
            let retained = keep(&window, row..page.end, None, row, true).unwrap();
            assert_eq!(retained, row..page.end);
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn row_prefixes_preserve_real_utf8_and_crlf_without_inserted_wrap_bytes() {
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let text = "éβ\r\nsecond🚀\nlast";
            let mut job = logs::text::job(text, &[], &[], None, &crate::theme::ISLAND_DARK);
            job.wrap.max_width = 30.;
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            let starts = row_bytes(text, &galley);
            assert_eq!(galley.text(), text);
            assert_eq!(starts[0], 0);
            assert_eq!(*starts.last().unwrap() as usize, text.len());
            assert!(starts.windows(2).all(|p| p[0] <= p[1]));
            assert!(starts.iter().all(|n| text.is_char_boundary(*n as usize)));
            assert!(starts.contains(&("éβ\r\n".len() as u32)));
        })
        .drop_without_applying_deltas();
    }
}
