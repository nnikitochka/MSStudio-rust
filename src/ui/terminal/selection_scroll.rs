//! Автопрокрутка локального выделения в Reworked Terminal. Источник ритма —
//! EditorImpl.ScrollingTimer IntelliJ: 20 логических px и 100ms цикл.
//! Здесь только владение жестом/время, реальные строки меняет VT worker.
use super::Grid;
use eframe::egui::{Pos2, Rect};
use msstudio::terminal::{Mode, Screen, TabId};
use std::time::Duration;

const CYCLE_DISTANCE: u32 = 20;
const CYCLE_SECONDS: f64 = 0.1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Pace {
    cycles: u32,
    lines: i32,
}
impl Pace {
    fn outside(distance: i32) -> Self {
        debug_assert_ne!(distance, 0);
        let magnitude = distance.unsigned_abs();
        Self {
            cycles: CYCLE_DISTANCE / magnitude + 1,
            lines: (1 + magnitude / CYCLE_DISTANCE) as i32 * distance.signum(),
        }
    }
}

#[derive(Clone, Copy)]
struct Timer {
    pace: Pace,
    passed: u32,
    next: Option<f64>,
}
impl Timer {
    fn start(pace: Pace, now: f64) -> Self {
        Self {
            pace,
            passed: 0,
            next: Some(now + CYCLE_SECONDS),
        }
    }
    fn tick(&mut self, now: f64) -> Tick {
        let next = *self.next.get_or_insert(now + CYCLE_SECONDS);
        let mut lines = None;
        if now >= next {
            self.passed += 1;
            if self.passed >= self.pace.cycles {
                self.passed = 0;
                lines = Some(self.pace.lines);
            }
            // Как coalescing Swing Timer: один цикл, а не пачка догоняющих
            // движений после задержки UI/worker. Обычная фаза не дрейфует.
            self.next = Some(if next + CYCLE_SECONDS > now {
                next + CYCLE_SECONDS
            } else {
                now + CYCLE_SECONDS
            });
        }
        Tick {
            lines,
            repaint: self
                .next
                .map(|at| Duration::from_secs_f64((at - now).max(0.001))),
        }
    }
}

#[derive(Default)]
pub(super) struct Tick {
    pub lines: Option<i32>,
    pub repaint: Option<Duration>,
}

#[derive(Clone, Copy)]
pub(super) struct Gesture {
    tab: TabId,
    grid: Grid,
    viewport: Rect,
    alternate: bool,
    timer: Option<Timer>,
}
impl Gesture {
    pub(super) fn new(tab: TabId, grid: Grid, viewport: Rect, screen: &Screen) -> Self {
        Self {
            tab,
            grid,
            viewport,
            alternate: screen.mode.contains(Mode::ALT_SCREEN),
            timer: None,
        }
    }
    pub(super) fn belongs(self, tab: TabId, grid: Grid, viewport: Rect, screen: &Screen) -> bool {
        self.tab == tab
            && self.grid == grid
            && self.viewport == viewport
            && self.alternate == screen.mode.contains(Mode::ALT_SCREEN)
    }
    pub(super) fn tab(self) -> TabId {
        self.tab
    }
    pub(super) fn outside(self) -> bool {
        self.timer.is_some()
    }
    fn distance(self, pos: Pos2) -> i32 {
        if pos.y < self.viewport.top() {
            (pos.y - self.viewport.top()) as i32
        } else if pos.y > self.viewport.bottom() {
            (pos.y - self.viewport.bottom()) as i32
        } else {
            0
        }
    }
    /// Если за видимой областью ещё есть история, не переносим lead на
    /// зажатую крайнюю ячейку: таймер двигает прежний конец выделения.
    pub(super) fn moved(&mut self, pos: Pos2, screen: &Screen, now: f64) -> bool {
        let dy = self.distance(pos);
        let available = if dy < 0 {
            screen.scroll_offset < screen.history_size
        } else {
            dy > 0 && screen.scroll_offset > 0
        };
        if self.alternate || !available {
            self.timer = None;
            return false;
        }
        let pace = Pace::outside(dy);
        if let Some(timer) = &mut self.timer {
            timer.pace = pace;
            // Изменение расстояния меняет порог текущего цикла, а не
            // запускает новый таймер на каждом mouse move.
        } else {
            self.timer = Some(Timer::start(pace, now));
        }
        true
    }
    pub(super) fn preserve_on_release(self, pos: Pos2) -> bool {
        self.outside() && self.distance(pos) != 0
    }
    pub(super) fn tick(&mut self, screen: &Screen, now: f64, allow_step: bool) -> Tick {
        let Some(timer) = &mut self.timer else {
            return Tick::default();
        };
        // Ведущий конец берётся из фактической сетки, не из старого
        // scroll_offset. После достижения начала/конца и без выделения
        // фоновый опрос не нужен. Новый вывод сам запросит перерисовку.
        let can_advance = !screen.mode.contains(Mode::ALT_SCREEN)
            && screen.selection_line.is_some_and(|line| {
                if timer.pace.lines < 0 {
                    line > -(screen.history_size as i32)
                } else {
                    line < screen.rows as i32 - 1
                }
            });
        if !can_advance {
            timer.next = None;
            timer.passed = 0;
            return Tick::default();
        }
        if allow_step {
            timer.tick(now)
        } else {
            // В кадре неоднозначного ввода не двигаемся. Следующий кадр
            // всё равно должен прийти, даже если указатель неподвижен.
            let next = *timer.next.get_or_insert(now + CYCLE_SECONDS);
            Tick {
                lines: None,
                repaint: Some(Duration::from_secs_f64((next - now).max(0.001))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idea_integer_cadence_and_symmetric_directions() {
        for (dy, cycles, lines) in [
            (1, 21, 1),
            (5, 5, 1),
            (19, 2, 1),
            (20, 2, 2),
            (21, 1, 2),
            (39, 1, 2),
            (40, 1, 3),
            (60, 1, 4),
        ] {
            assert_eq!(Pace::outside(dy), Pace { cycles, lines });
            assert_eq!(
                Pace::outside(-dy),
                Pace {
                    cycles,
                    lines: -lines
                }
            );
        }
    }

    #[test]
    fn timer_waits_full_cycles_and_retains_phase_on_motion_no_catchup() {
        let mut timer = Timer::start(Pace::outside(5), 1.0);
        assert_eq!(timer.tick(1.05).lines, None);
        assert_eq!(timer.tick(1.101).lines, None);
        assert_eq!(timer.tick(1.201).lines, None);
        timer.pace = Pace::outside(-19);
        assert_eq!(timer.tick(1.25).lines, None);
        assert_eq!(timer.tick(1.301).lines, Some(-1));
        timer.pace = Pace::outside(40);
        assert_eq!(timer.tick(2.0).lines, Some(3));
        assert_eq!(timer.tick(2.0).lines, None);
    }

    #[test]
    fn gesture_reentry_bounds_tab_and_alternate_stop_timed_wakes() {
        use eframe::egui::{pos2, vec2};
        use msstudio::terminal::{RGB, Sessions};
        let mut tabs = Sessions::default();
        let tab = tabs.open(|| ()).unwrap();
        let other_tab = tabs.open(|| ()).unwrap();
        let rect = Rect::from_min_size(pos2(0., 100.), vec2(160., 100.));
        let grid = Grid {
            rect,
            cell: vec2(8., 20.),
            cols: 20,
            rows: 5,
        };
        let mut screen = Screen {
            columns: 20,
            rows: 5,
            mode: Mode::NONE,
            scroll_offset: 0,
            history_size: 50,
            selection_line: Some(3),
            background: RGB { r: 0, g: 0, b: 0 },
            cells: Vec::new(),
            cursor: None,
            links: Vec::new(),
        };
        let mut gesture = Gesture::new(tab, grid, rect, &screen);
        assert!(gesture.belongs(tab, grid, rect, &screen));
        assert!(!gesture.belongs(other_tab, grid, rect, &screen));
        assert!(!gesture.belongs(tab, grid, rect.translate(vec2(0., 1.)), &screen));
        assert!(!gesture.moved(pos2(10., 201.), &screen, 1.0)); // bottom already reached
        assert!(gesture.moved(pos2(10., 60.), &screen, 1.0));
        assert!(gesture.preserve_on_release(pos2(10., 60.)));
        assert_eq!(gesture.tick(&screen, 1.101, false).lines, None);
        assert!(gesture.tick(&screen, 1.101, false).repaint.is_some());
        assert_eq!(gesture.tick(&screen, 1.102, true).lines, Some(-3));
        assert!(!gesture.moved(pos2(10., 150.), &screen, 1.15));
        assert!(gesture.tick(&screen, 2.0, true).repaint.is_none());
        assert!(gesture.moved(pos2(10., 60.), &screen, 2.0));
        screen.scroll_offset = 50;
        screen.selection_line = Some(-50);
        let stopped = gesture.tick(&screen, 2.2, true);
        assert!(stopped.lines.is_none() && stopped.repaint.is_none());
        screen.mode = Mode::ALT_SCREEN;
        assert!(!gesture.belongs(tab, grid, rect, &screen));
        assert!(gesture.tick(&screen, 2.4, true).repaint.is_none());
    }
}
