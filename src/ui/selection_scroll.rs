//! Общий ритм автопрокрутки выделения из IDEA EditorImpl.ScrollingTimer.
//! Только время/направление, никаких UI действий и владения документом.
use eframe::egui::{Pos2, Rect};
use std::time::Duration;

const CYCLE_DISTANCE: u32 = 20;
pub(super) const CYCLE_SECONDS: f64 = 0.1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Pace {
    pub cycles: u32,
    pub lines: i32,
}
impl Pace {
    pub fn outside(distance: i32) -> Self {
        debug_assert_ne!(distance, 0);
        let magnitude = distance.unsigned_abs();
        Self {
            cycles: CYCLE_DISTANCE / magnitude + 1,
            lines: (1 + magnitude / CYCLE_DISTANCE) as i32 * distance.signum(),
        }
    }
}

#[derive(Clone, Copy)]
struct Axis {
    pace: Pace,
    passed: u32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Timer {
    axes: [Option<Axis>; 2],
    next: Option<f64>,
}

#[derive(Default)]
pub(super) struct Step {
    pub x: i32,
    pub y: i32,
    pub repaint: Option<Duration>,
}

impl Timer {
    pub fn active(&self) -> bool {
        self.axes.iter().any(Option::is_some)
    }

    pub fn direction(&self, axis: usize) -> i32 {
        self.axes[axis].map_or(0, |axis| axis.pace.lines.signum())
    }

    pub fn stop_axis(&mut self, axis: usize) {
        self.axes[axis] = None;
        if !self.active() {
            self.next = None;
        }
    }

    /// Разные пороги X/Y, один фазовый таймер. Изменение расстояния
    /// не перезапускает уже прошедшие циклы. Ноль — возвращение в область.
    pub fn update(&mut self, dx: i32, dy: i32, now: f64) {
        for (axis, distance) in self.axes.iter_mut().zip([dx, dy]) {
            if distance == 0 {
                *axis = None;
            } else {
                let pace = Pace::outside(distance);
                if let Some(axis) = axis {
                    axis.pace = pace;
                } else {
                    *axis = Some(Axis { pace, passed: 0 });
                }
            }
        }
        if self.active() {
            self.next.get_or_insert(now + CYCLE_SECONDS);
        } else {
            self.next = None;
        }
    }

    /// Coalescing: при опоздавшем кадре ровно один цикл, без догоняющего
    /// пакета действий и без постоянных wake после остановки.
    pub fn tick(&mut self, now: f64, allow_step: bool) -> Step {
        let Some(next) = self.next else {
            return Step::default();
        };
        let mut delta = [0; 2];
        if now >= next && allow_step {
            for (axis, delta) in self.axes.iter_mut().zip(&mut delta) {
                if let Some(axis) = axis {
                    axis.passed += 1;
                    if axis.passed >= axis.pace.cycles {
                        axis.passed = 0;
                        *delta = axis.pace.lines;
                    }
                }
            }
            self.next = Some(if next + CYCLE_SECONDS > now {
                next + CYCLE_SECONDS
            } else {
                now + CYCLE_SECONDS
            });
        }
        Step {
            x: delta[0],
            y: delta[1],
            repaint: self
                .next
                .map(|at| Duration::from_secs_f64((at - now).max(0.001))),
        }
    }
}

pub(super) fn overflow(pos: Pos2, rect: Rect) -> [i32; 2] {
    fn axis(value: f32, min: f32, max: f32) -> i32 {
        if value < min {
            (value - min) as i32
        } else if value > max {
            (value - max) as i32
        } else {
            0
        }
    }
    [
        axis(pos.x, rect.left(), rect.right()),
        axis(pos.y, rect.top(), rect.bottom()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    #[test]
    fn exact_independent_idea_pace_and_coalescing() {
        let mut timer = Timer::default();
        timer.update(5, -40, 1.);
        assert!(timer.active());
        assert_eq!((timer.tick(1.05, true).x, timer.tick(1.05, true).y), (0, 0));
        let one = timer.tick(1.101, true);
        assert_eq!((one.x, one.y), (0, -3));
        timer.update(19, -40, 1.15);
        let two = timer.tick(1.201, true);
        assert_eq!((two.x, two.y), (1, -3));
        let late = timer.tick(4., true);
        assert_eq!((late.x, late.y), (0, -3));
        let same = timer.tick(4., true);
        assert_eq!((same.x, same.y), (0, 0));
        timer.stop_axis(0);
        assert_eq!(timer.direction(0), 0);
        timer.update(0, 0, 4.1);
        assert!(!timer.active());
        assert!(timer.tick(9., true).repaint.is_none());
    }

    #[test]
    fn overflow_and_ambiguous_frame_do_not_move() {
        let rect = Rect::from_min_size(pos2(20., 50.), vec2(100., 80.));
        assert_eq!(overflow(pos2(0., 180.), rect), [-20, 50]);
        assert_eq!(overflow(pos2(120., 130.), rect), [0, 0]);
        let mut timer = Timer::default();
        timer.update(-40, 40, 0.);
        let blocked = timer.tick(0.101, false);
        assert_eq!((blocked.x, blocked.y), (0, 0));
        assert!(blocked.repaint.is_some());
        let next = timer.tick(0.102, true);
        assert_eq!((next.x, next.y), (-3, 3));
    }
}
