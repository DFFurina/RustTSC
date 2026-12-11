//! 像素矩形与几何工具。

/// 像素矩形，物理像素，右下开区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    /// 左上角 x。
    pub x: u32,
    /// 左上角 y。
    pub y: u32,
    /// 宽。
    pub w: u32,
    /// 高。
    pub h: u32,
}

impl Rect {
    /// 空矩形。
    pub const EMPTY: Rect = Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    /// 直接构造。
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// 面积为零。
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// 右边（不含）。
    pub const fn right(&self) -> u32 {
        self.x + self.w
    }

    /// 下边（不含）。
    pub const fn bottom(&self) -> u32 {
        self.y + self.h
    }

    /// 像素数。
    pub const fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    /// 是否包含某个像素。
    pub const fn has(&self, x: u32, y: u32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// 相交；不相交返回空。
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= x || b <= y {
            Rect::EMPTY
        } else {
            Rect::new(x, y, r - x, b - y)
        }
    }

    /// 外接矩形。
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        Rect::new(x, y, r - x, b - y)
    }

    /// 裁到 w×h 之内。
    pub fn clamp(&self, w: u32, h: u32) -> Rect {
        self.intersect(&Rect::new(0, 0, w, h))
    }

    /// 四周外扩 m 像素后再裁到 w×h。
    pub fn inflate(&self, m: u32, w: u32, h: u32) -> Rect {
        if self.is_empty() {
            return Rect::EMPTY;
        }
        let x = self.x.saturating_sub(m);
        let y = self.y.saturating_sub(m);
        let r = self.right().saturating_add(m).min(w);
        let b = self.bottom().saturating_add(m).min(h);
        if r <= x || b <= y {
            Rect::EMPTY
        } else {
            Rect::new(x, y, r - x, b - y)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersect_union() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(a.intersect(&b), Rect::new(5, 5, 5, 5));
        assert_eq!(a.union(&b), Rect::new(0, 0, 15, 15));
        assert!(a.intersect(&Rect::new(20, 20, 1, 1)).is_empty());
        assert_eq!(a.area(), 100);
        assert!(a.has(9, 9));
        assert!(!a.has(10, 9));
    }

    #[test]
    fn clamp_and_inflate() {
        let a = Rect::new(8, 8, 10, 10);
        assert_eq!(a.clamp(12, 12), Rect::new(8, 8, 4, 4));
        // 左右各外扩 4 后右/下边界仍被裁到画布内，所以宽高是 10 + 2*4 = 18 的截断值。
        assert_eq!(a.inflate(4, 20, 20), Rect::new(4, 4, 16, 16));
        assert_eq!(
            Rect::new(0, 0, 2, 2).inflate(1, 100, 100),
            Rect::new(0, 0, 3, 3)
        );
    }
}
