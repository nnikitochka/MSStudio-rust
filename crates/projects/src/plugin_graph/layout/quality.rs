//! Точные метрики уже построенных стрелок; общие концы и повороты не считаем пересечениями.

use super::Route;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Quality {
    length: u64,
    bends: usize,
    crossings: usize,
    tail: u32,
    longest: u32,
}
impl Quality {
    /// Более плотную расстановку принимаем, только если сокращаются и пересечения, и суммарный путь.
    pub(super) fn warm_improvement(&self, old: &Self) -> bool {
        self.crossings < old.crossings
            && self.length < old.length
            && self.tail <= old.tail
            && self.longest <= old.longest
    }

    /// После свободной расстановки требуем выигрыша одновременно по
    /// пересечениям и расстояниям; длинные стрелки не жертвуем ради числа.
    pub(super) fn free_improvement(&self, old: &Self) -> bool {
        self.crossings * 10 <= old.crossings * 9
            && self.length * 10 <= old.length * 9
            && self.crossings < old.crossings
            && self.length < old.length
            && self.tail <= old.tail
            && self.longest <= old.longest
    }
    pub(super) fn preferred_free(&self, old: &Self) -> bool {
        (
            self.crossings,
            self.length,
            self.tail,
            self.longest,
            self.bends,
        ) < (old.crossings, old.length, old.tail, old.longest, old.bends)
    }

    /// Пересчитывать всю геометрию имеет смысл только при заметном выигрыше
    /// в читаемости и без неограниченного увеличения длины стрелок.
    pub(super) fn substantially_clearer(&self, old: Self) -> bool {
        self.crossings * 5 < old.crossings * 4
            && self.length * 2 <= old.length * 3
            && u64::from(self.tail) * 20 <= u64::from(old.tail) * 27
            && u64::from(self.longest) * 20 <= u64::from(old.longest) * 27
    }

    /// На малой карте при равном числе пересечений предпочитаем более
    /// понятное направление цепочки вместо нескольких лишних поворотов.
    pub(super) fn more_readable(&self, old: Self) -> bool {
        if self.crossings == old.crossings && self.bends == old.bends {
            return self.improves(old);
        }
        (self.crossings < old.crossings
            || (self.crossings == old.crossings && self.bends < old.bends))
            && self.length * 2 <= old.length * 3
            && self.tail * 2 <= old.tail * 3
            && self.longest * 2 <= old.longest * 3
    }

    /// Приоритет возврата читаемости: допускаем ограниченный дополнительный
    /// путь только за реальное уменьшение пересечений. Планарные карты не портим.
    pub(super) fn clearer_than(&self, old: Self) -> bool {
        if self.crossings == old.crossings {
            return self.improves(old);
        }
        self.crossings < old.crossings
            && self.length * 2 <= old.length * 3
            && self.tail * 2 <= old.tail * 3
            && self.longest * 2 <= old.longest * 3
    }

    pub(super) fn crossings(&self) -> usize {
        self.crossings
    }

    pub(super) fn improves(&self, old: Self) -> bool {
        self.improves_ref(&old)
    }
    pub(super) fn improves_ref(&self, old: &Self) -> bool {
        self.length < old.length
            && self.crossings <= old.crossings
            && self.tail <= old.tail
            && self.longest <= old.longest
    }
}
pub(super) fn measure<'a>(routes: impl Iterator<Item = &'a Route>) -> Quality {
    let mut total = Quality::default();
    let mut lengths = Vec::new();
    let mut ys = Vec::new();
    let mut events = Vec::new();
    for r in routes {
        total.bends += r.points.len().saturating_sub(2);
        let mut length = 0;
        for p in r.points.windows(2) {
            let (a, b) = (p[0], p[1]);
            length += a.x.abs_diff(b.x) + a.y.abs_diff(b.y);
            if a.y == b.y {
                ys.push(a.y);
                // В одной точке сначала снимаем оконченные горизонтали, потом
                // считаем вертикали и лишь затем добавляем новые горизонтали.
                events.push((a.x.min(b.x), 2, a.y, a.y));
                events.push((a.x.max(b.x), 0, a.y, a.y));
            } else {
                events.push((a.x, 1, a.y.min(b.y), a.y.max(b.y)));
            }
        }
        total.length += u64::from(length);
        lengths.push(length);
    }
    ys.sort_unstable();
    ys.dedup();
    events.sort_unstable();
    let mut tree = vec![0_i32; ys.len() + 1];
    let prefix = |mut i: usize, t: &[i32]| -> i32 {
        let mut sum = 0;
        while i > 0 {
            sum += t[i];
            i &= i - 1;
        }
        sum
    };
    for (_, kind, lo, hi) in events {
        if kind == 1 {
            let a = ys.partition_point(|&y| y <= lo);
            let b = ys.partition_point(|&y| y < hi);
            total.crossings += (prefix(b, &tree) - prefix(a, &tree)) as usize;
        } else {
            let mut i = ys.binary_search(&lo).unwrap() + 1;
            while i < tree.len() {
                tree[i] += if kind == 0 { -1 } else { 1 };
                i += 1 << i.trailing_zeros();
            }
        }
    }
    if !lengths.is_empty() {
        lengths.sort_unstable();
        total.tail = lengths[(lengths.len() * 9).div_ceil(10) - 1];
        total.longest = lengths[lengths.len() - 1];
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crossing_reduction_cannot_buy_excessively_long_routes() {
        let q = || Quality {
            length: 10000,
            crossings: 100,
            bends: 100,
            tail: 500,
            longest: 1000,
        };
        let candidate = Quality {
            length: 13000,
            crossings: 61,
            bends: 120,
            tail: 660,
            longest: 1300,
        };
        assert!(candidate.substantially_clearer(q()));
        assert!(
            !Quality {
                longest: 1500,
                ..candidate
            }
            .substantially_clearer(q())
        );
        assert!(
            !Quality {
                tail: 800,
                ..candidate
            }
            .substantially_clearer(q())
        );
        assert!(
            !Quality {
                crossings: 100,
                ..candidate
            }
            .substantially_clearer(q())
        );
    }
}
impl Quality {
    pub(super) fn no_worse(&self, old: &Self) -> bool {
        self.crossings <= old.crossings
            && self.length <= old.length
            && self.tail <= old.tail
            && self.longest <= old.longest
    }
}

impl Quality {
    pub(super) fn length(&self) -> u64 {
        self.length
    }
    pub(super) fn tail(&self) -> u32 {
        self.tail
    }
    pub(super) fn longest(&self) -> u32 {
        self.longest
    }
}
