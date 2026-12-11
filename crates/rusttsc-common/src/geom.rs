//! 几何类型：点、尺寸、矩形。
//!
//! 全部用 i32/u16 的窄表示，纵横坐标在 RDP 里最大到 4096，但多显示器
//! 拼起来的虚拟桌面可以更宽，所以用 i32 存坐标、u32 存尺寸。

use core::fmt;

/// 点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// 尺寸。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Size {
    pub w: u32,
    pub h: u32,
}

/// 矩形，半开区间语义：覆盖 [x, x+w) × [y, y+h)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Point {
    /// 新建。
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

impl Size {
    /// 新建。
    pub const fn new(w: u32, h: u32) -> Self {
        Self { w, h }
    }

    /// 像素总数。
    pub const fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// 是否为零尺寸。
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }
}

impl Rect {
    /// 空矩形。
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    /// 新建。
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// 左上角。
    pub const fn origin(&self) -> Point {
        Point::new(self.x, self.y)
    }

    /// 尺寸。
    pub const fn size(&self) -> Size {
        Size::new(self.w, self.h)
    }

    /// 左边界（含）。
    pub const fn left(&self) -> i32 {
        self.x
    }

    /// 上边界（含）。
    pub const fn top(&self) -> i32 {
        self.y
    }

    /// 右边界（不含）。
    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.w as i32)
    }

    /// 下边界（不含）。
    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h as i32)
    }

    /// 是否零面积。
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// 像素总数。
    pub const fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// 是否包含点。
    pub const fn contains(&self, p: Point) -> bool {
        p.x >= self.left() && p.x < self.right() && p.y >= self.top() && p.y < self.bottom()
    }

    /// 求交，无交集返回 EMPTY。
    pub fn intersect(&self, o: &Rect) -> Rect {
        let l = self.left().max(o.left());
        let t = self.top().max(o.top());
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= l || b <= t {
            return Rect::EMPTY;
        }
        Rect::new(l, t, (r - l) as u32, (b - t) as u32)
    }

    /// 求并（最小包围盒）。
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let l = self.left().min(o.left());
        let t = self.top().min(o.top());
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        Rect::new(l, t, (r - l) as u32, (b - t) as u32)
    }

    /// 是否与另一矩形有面积重叠。
    pub fn overlaps(&self, o: &Rect) -> bool {
        !self.intersect(o).is_empty()
    }

    /// 内缩（负数为外扩），结果不会变成负尺寸。
    pub fn inflate(&self, dx: i32, dy: i32) -> Rect {
        let l = self.left() - dx;
        let t = self.top() - dy;
        let r = self.right() + dx;
        let b = self.bottom() + dy;
        if r <= l || b <= t {
            return Rect::EMPTY;
        }
        Rect::new(l, t, (r - l) as u32, (b - t) as u32)
    }

    /// 裁到给定边界内。
    pub fn clamp_to(&self, bounds: &Rect) -> Rect {
        self.intersect(bounds)
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}+{}+{}", self.w, self.h, self.x, self.y)
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.w, self.h)
    }
}

/// 脏区集合：合并同一次更新的矩形，避免海量小 PDU 的头开销。
#[derive(Debug, Default, Clone)]
pub struct DirtyRegion {
    rects: Vec<Rect>,
    /// 合并上限，超过就退化成整屏脏区。
    cap: usize,
}

impl DirtyRegion {
    /// 新建，cap 为最多保留的矩形数。
    pub fn new(cap: usize) -> Self {
        Self {
            rects: Vec::with_capacity(cap.min(64)),
            cap: cap.max(1),
        }
    }

    /// 加入一个矩形，空矩形忽略。
    pub fn push(&mut self, r: Rect) {
        if r.is_empty() {
            return;
        }
        // 先尝试并入已有矩形，能省一次上传。
        for cur in &mut self.rects {
            if cur.overlaps(&r) || touches(cur, &r) {
                *cur = cur.union(&r);
                return;
            }
        }
        if self.rects.len() >= self.cap {
            // 超上限就整体合并成一个包围盒，保证不丢更新。
            let mut all = self.rects[0];
            for cur in &self.rects {
                all = all.union(cur);
            }
            self.rects.clear();
            self.rects.push(all.union(&r));
            return;
        }
        self.rects.push(r);
    }

    /// 直接标记整屏。
    pub fn full(&mut self, bounds: Rect) {
        self.rects.clear();
        self.rects.push(bounds);
    }

    /// 取出全部矩形并清空。
    pub fn take(&mut self) -> Vec<Rect> {
        core::mem::take(&mut self.rects)
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// 矩形数量。
    pub fn len(&self) -> usize {
        self.rects.len()
    }
}

/// 两个矩形是否边缘相邻（共享一条边且投影重叠）。
fn touches(a: &Rect, b: &Rect) -> bool {
    let v_overlap = a.left() < b.right() && b.left() < a.right();
    let h_overlap = a.top() < b.bottom() && b.top() < a.bottom();
    let v_touch = a.bottom() == b.top() || b.bottom() == a.top();
    let h_touch = a.right() == b.left() || b.right() == a.left();
    (v_touch && v_overlap) || (h_touch && h_overlap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersect_and_union() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(a.intersect(&b), Rect::new(5, 5, 5, 5));
        assert_eq!(a.union(&b), Rect::new(0, 0, 15, 15));
    }

    #[test]
    fn disjoint_intersect_is_empty() {
        let a = Rect::new(0, 0, 4, 4);
        let b = Rect::new(8, 8, 4, 4);
        assert!(a.intersect(&b).is_empty());
        assert!(!a.overlaps(&b));
    }

    #[test]
    fn contains_is_half_open() {
        let a = Rect::new(0, 0, 10, 10);
        assert!(a.contains(Point::new(9, 9)));
        assert!(!a.contains(Point::new(10, 9)));
    }

    #[test]
    fn dirt_merges_adjacent() {
        let mut d = DirtyRegion::new(16);
        d.push(Rect::new(0, 0, 4, 4));
        d.push(Rect::new(4, 0, 4, 4));
        assert_eq!(d.len(), 1);
        assert_eq!(d.take()[0], Rect::new(0, 0, 8, 4));
    }

    #[test]
    fn dirt_collapses_when_over_cap() {
        let mut d = DirtyRegion::new(2);
        d.push(Rect::new(0, 0, 2, 2));
        d.push(Rect::new(100, 100, 2, 2));
        d.push(Rect::new(200, 200, 2, 2));
        assert_eq!(d.len(), 1);
        assert_eq!(d.take()[0], Rect::new(0, 0, 202, 202));
    }

    #[test]
    fn empty_rect_ignored() {
        let mut d = DirtyRegion::new(4);
        d.push(Rect::EMPTY);
        assert!(d.is_empty());
    }
}
