//! 脏区集合：只重绘变化的矩形，满溢后退化成整屏。

use crate::geom::Rect;

/// 脏区上限；超过就按整屏处理，避免列表无界增长。
pub const MAX_RECTS: usize = 64;

/// 一帧的脏区。
#[derive(Clone, Debug)]
pub struct Damage {
    rects: [Rect; MAX_RECTS],
    n: usize,
    full: bool,
}

impl Default for Damage {
    fn default() -> Self {
        Self::new()
    }
}

impl Damage {
    /// 空集合。
    pub fn new() -> Self {
        Self {
            rects: [Rect::EMPTY; MAX_RECTS],
            n: 0,
            full: false,
        }
    }

    /// 清空，保留容量。
    pub fn clear(&mut self) {
        self.n = 0;
        self.full = false;
    }

    /// 没有任何变化。
    pub fn is_empty(&self) -> bool {
        !self.full && self.n == 0
    }

    /// 标记整屏。
    pub fn set_full(&mut self, w: u32, h: u32) {
        self.full = true;
        self.n = 0;
        self.rects[0] = Rect::new(0, 0, w, h);
    }

    /// 是否整屏。
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// 矩形个数。
    pub fn count(&self) -> usize {
        if self.full {
            1
        } else {
            self.n
        }
    }

    /// 矩形列表。
    pub fn rects(&self) -> &[Rect] {
        if self.full {
            &self.rects[..1]
        } else {
            &self.rects[..self.n]
        }
    }

    /// 加入一个脏区；满了就升级成整屏。
    pub fn add(&mut self, r: Rect, w: u32, h: u32) {
        if r.is_empty() {
            return;
        }
        if self.full {
            return;
        }
        if self.n == MAX_RECTS {
            self.set_full(w, h);
            return;
        }
        self.rects[self.n] = r;
        self.n += 1;
    }

    /// 脏区总像素数。
    pub fn area(&self) -> u64 {
        self.rects().iter().map(|r| r.area()).sum()
    }

    /// 合并重叠或贴边的矩形；贪心一轮，够用且不分配。
    pub fn merge(&mut self) {
        if self.full || self.n < 2 {
            return;
        }
        let mut changed = true;
        while changed {
            changed = false;
            let mut i = 0;
            while i < self.n {
                let mut j = i + 1;
                while j < self.n {
                    let a = self.rects[i];
                    let b = self.rects[j];
                    let u = a.union(&b);
                    // 合并后的多出面积不超过两者之和的两成，就认为值得合并
                    let slack = (a.area() + b.area()) / 5 + 64;
                    if u.area() <= a.area() + b.area() + slack {
                        self.rects[i] = u;
                        self.rects[j] = self.rects[self.n - 1];
                        self.rects[self.n - 1] = Rect::EMPTY;
                        self.n -= 1;
                        changed = true;
                        continue;
                    }
                    j += 1;
                }
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_goes_full() {
        let mut d = Damage::new();
        for i in 0..MAX_RECTS {
            d.add(Rect::new(i as u32 * 100, 0, 8, 8), 4096, 4096);
        }
        assert_eq!(d.count(), MAX_RECTS);
        d.add(Rect::new(0, 0, 1, 1), 64, 64);
        assert!(d.is_full());
        assert_eq!(d.rects()[0], Rect::new(0, 0, 64, 64));
    }

    #[test]
    fn merge_folds_neighbours() {
        let mut d = Damage::new();
        d.add(Rect::new(0, 0, 100, 100), 4096, 4096);
        d.add(Rect::new(100, 0, 100, 100), 4096, 4096);
        d.merge();
        assert_eq!(d.count(), 1);
        assert_eq!(d.rects()[0], Rect::new(0, 0, 200, 100));
    }

    #[test]
    fn merge_keeps_far_apart() {
        let mut d = Damage::new();
        d.add(Rect::new(0, 0, 10, 10), 4096, 4096);
        d.add(Rect::new(4000, 4000, 10, 10), 4096, 4096);
        d.merge();
        assert_eq!(d.count(), 2);
    }

    #[test]
    fn empty_add_is_noop() {
        let mut d = Damage::new();
        d.add(Rect::EMPTY, 64, 64);
        assert!(d.is_empty());
    }
}
