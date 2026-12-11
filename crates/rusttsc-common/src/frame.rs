//! 帧缓冲与帧池。
//!
//! 远程桌面每秒可能有几十帧，每帧都新分配是内存抖动的主要来源。
//! `FramePool` 按「屏幕尺寸」缓存若干块缓冲，取用与归还都是 O(1)，
//! 归还后内容不清零（覆盖写），只更新有效区域。

use crate::error::{CommonError, Result};
use crate::geom::{Rect, Size};
use crate::pixel::PixelFmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 一帧桌面像素。
#[derive(Debug)]
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub stride: usize,
    pub fmt: PixelFmt,
    pub data: Box<[u8]>,
    /// 本帧被更新的区域，渲染层据此只上传脏区。
    pub dirty: Vec<Rect>,
    /// 本帧序号，用于丢帧统计。
    pub seq: u64,
}

impl Frame {
    /// 新建一帧，内容清零。
    pub fn new(w: u32, h: u32, fmt: PixelFmt) -> Result<Self> {
        if w == 0 || h == 0 {
            return Err(CommonError::ZeroSize { what: "frame" });
        }
        let stride = fmt.stride_for(w);
        let len = stride
            .checked_mul(h as usize)
            .ok_or(CommonError::TooLarge {
                what: "frame",
                value: stride.saturating_mul(h as usize),
                max: usize::MAX,
            })?;
        Ok(Self {
            w,
            h,
            stride,
            fmt,
            data: vec![0u8; len].into_boxed_slice(),
            dirty: Vec::new(),
            seq: 0,
        })
    }

    /// 尺寸。
    pub fn size(&self) -> Size {
        Size::new(self.w, self.h)
    }

    /// 整帧边界矩形。
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    /// 整帧字节数。
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// 是否无数据。
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// 取某一行的一段可写切片。越界返回 None。
    pub fn row_mut(&mut self, y: u32, x: u32, w: u32) -> Option<&mut [u8]> {
        if y >= self.h || x.saturating_add(w) > self.w {
            return None;
        }
        let bpp = self.fmt.bpp();
        let start = y as usize * self.stride + x as usize * bpp;
        let end = start + w as usize * bpp;
        self.data.get_mut(start..end)
    }

    /// 清空脏区列表（帧被消费后调用）。
    pub fn clear_dirty(&mut self) {
        self.dirty.clear();
    }

    /// 标记整屏脏。
    pub fn mark_full(&mut self) {
        let b = self.bounds();
        self.dirty.clear();
        self.dirty.push(b);
    }

    /// 追加脏区。
    pub fn mark(&mut self, r: Rect) {
        if !r.is_empty() {
            self.dirty.push(r);
        }
    }

    /// 把另一帧的某个矩形拷贝进来（同格式）。
    pub fn blit_from(&mut self, src: &Frame, r: Rect) -> bool {
        if self.fmt != src.fmt || r.x < 0 || r.y < 0 {
            return false;
        }
        let (x, y, w, h) = (r.x as u32, r.y as u32, r.w, r.h);
        if x + w > self.w || y + h > self.h || x + w > src.w || y + h > src.h {
            return false;
        }
        let bpp = self.fmt.bpp();
        let row_bytes = w as usize * bpp;
        for i in 0..h {
            let so = (y + i) as usize * src.stride + x as usize * bpp;
            let do_ = (y + i) as usize * self.stride + x as usize * bpp;
            self.data[do_..do_ + row_bytes].copy_from_slice(&src.data[so..so + row_bytes]);
        }
        self.mark(r);
        true
    }
}

/// 帧池统计。
#[derive(Debug, Default)]
pub struct PoolStats {
    /// 命中复用的次数。
    pub reused: AtomicU64,
    /// 新分配的次数。
    pub allocated: AtomicU64,
    /// 因池空而新建后丢弃归还的次数（溢出丢弃）。
    pub dropped: AtomicU64,
}

impl PoolStats {
    /// 读一份快照。
    pub fn snap(&self) -> (u64, u64, u64) {
        (
            self.reused.load(Ordering::Relaxed),
            self.allocated.load(Ordering::Relaxed),
            self.dropped.load(Ordering::Relaxed),
        )
    }
}

/// 帧缓冲池。按 (w,h,fmt) 匹配复用，容量固定，满了就丢。
pub struct FramePool {
    w: u32,
    h: u32,
    fmt: PixelFmt,
    cap: usize,
    free: Mutex<Vec<Box<[u8]>>>,
    stats: Arc<PoolStats>,
}

impl FramePool {
    /// 建池。cap 为缓存的缓冲块数，建议 2-4。
    pub fn new(w: u32, h: u32, fmt: PixelFmt, cap: usize) -> Self {
        Self {
            w,
            h,
            fmt,
            cap: cap.max(1),
            free: Mutex::new(Vec::new()),
            stats: Arc::new(PoolStats::default()),
        }
    }

    /// 池的尺寸。
    pub fn size(&self) -> Size {
        Size::new(self.w, self.h)
    }

    /// 池的像素格式。
    pub fn fmt(&self) -> PixelFmt {
        self.fmt
    }

    /// 统计句柄。
    pub fn stats(&self) -> Arc<PoolStats> {
        Arc::clone(&self.stats)
    }

    /// 取一帧。优先复用，否则新分配。
    pub fn take(&self) -> Result<Frame> {
        let stride = self.fmt.stride_for(self.w);
        let len = stride * self.h as usize;
        let buf = {
            let mut g = self
                .free
                .lock()
                .map_err(|_| CommonError::PoolExhausted { cap: self.cap })?;
            match g.pop() {
                Some(b) if b.len() == len => {
                    self.stats.reused.fetch_add(1, Ordering::Relaxed);
                    b
                }
                Some(_) | None => {
                    self.stats.allocated.fetch_add(1, Ordering::Relaxed);
                    vec![0u8; len].into_boxed_slice()
                }
            }
        };
        Ok(Frame {
            w: self.w,
            h: self.h,
            stride,
            fmt: self.fmt,
            data: buf,
            dirty: Vec::with_capacity(4),
            seq: 0,
        })
    }

    /// 归还一块缓冲。池满则丢弃并计数。
    pub fn give(&self, data: Box<[u8]>) {
        if let Ok(mut g) = self.free.lock() {
            if g.len() < self.cap {
                g.push(data);
                return;
            }
        }
        self.stats.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// 当前空闲块数。
    pub fn free_count(&self) -> usize {
        self.free.lock().map(|g| g.len()).unwrap_or(0)
    }
}

/// 帧的智能归还：离开作用域自动把缓冲还给池。
pub struct FrameGuard {
    frame: Option<Frame>,
    pool: Arc<FramePool>,
}

impl FrameGuard {
    /// 从池里取一帧并包成守卫。
    pub fn take(pool: Arc<FramePool>) -> Result<Self> {
        let f = pool.take()?;
        Ok(Self {
            frame: Some(f),
            pool,
        })
    }

    /// 可变借用帧。
    pub fn frame_mut(&mut self) -> &mut Frame {
        // take() 后 frame 一定是 Some，这里用 expect 之外的方式保证不 panic：
        // 用 Option::as_mut 的替换语义，None 时给出零尺寸帧也只会在 bug 下发生。
        match self.frame.as_mut() {
            Some(f) => f,
            None => unreachable!("FrameGuard used after take_frame"),
        }
    }

    /// 不可变借用帧。
    pub fn frame(&self) -> &Frame {
        match self.frame.as_ref() {
            Some(f) => f,
            None => unreachable!("FrameGuard used after take_frame"),
        }
    }

    /// 取走帧，缓冲不再归还（交给上层持有）。
    pub fn take_frame(mut self) -> Frame {
        match self.frame.take() {
            Some(f) => f,
            None => unreachable!("FrameGuard used twice"),
        }
    }
}

impl Drop for FrameGuard {
    fn drop(&mut self) {
        if let Some(f) = self.frame.take() {
            self.pool.give(f.data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_frame_geometry() {
        let f = Frame::new(16, 4, PixelFmt::Bgra8888).unwrap();
        assert_eq!(f.stride, 64);
        assert_eq!(f.len(), 256);
        assert_eq!(f.bounds(), Rect::new(0, 0, 16, 4));
    }

    #[test]
    fn zero_size_rejected() {
        assert!(matches!(
            Frame::new(0, 10, PixelFmt::Bgra8888),
            Err(CommonError::ZeroSize { .. })
        ));
    }

    #[test]
    fn row_mut_bounds_checked() {
        let mut f = Frame::new(8, 2, PixelFmt::Bgra8888).unwrap();
        assert!(f.row_mut(1, 4, 4).is_some());
        assert!(f.row_mut(2, 0, 4).is_none());
        assert!(f.row_mut(0, 6, 4).is_none());
    }

    #[test]
    fn pool_reuses_buffer() {
        let pool = FramePool::new(8, 8, PixelFmt::Bgra8888, 2);
        let f1 = pool.take().unwrap();
        pool.give(f1.data);
        let _f2 = pool.take().unwrap();
        let (reused, allocated, _) = pool.stats().snap();
        assert_eq!(reused, 1);
        assert_eq!(allocated, 1);
    }

    #[test]
    fn pool_drops_when_full() {
        let pool = FramePool::new(4, 4, PixelFmt::Rgb565, 1);
        let a = pool.take().unwrap();
        let b = pool.take().unwrap();
        pool.give(a.data);
        pool.give(b.data);
        let (_, _, dropped) = pool.stats().snap();
        assert_eq!(dropped, 1);
        assert_eq!(pool.free_count(), 1);
    }

    #[test]
    fn guard_returns_buffer() {
        let pool = Arc::new(FramePool::new(4, 4, PixelFmt::Bgra8888, 2));
        {
            let mut g = FrameGuard::take(Arc::clone(&pool)).unwrap();
            g.frame_mut().mark_full();
            assert_eq!(g.frame().dirty.len(), 1);
        }
        assert_eq!(pool.free_count(), 1);
    }

    #[test]
    fn blit_copies_and_marks() {
        let mut dst = Frame::new(8, 8, PixelFmt::Bgra8888).unwrap();
        let mut src = Frame::new(8, 8, PixelFmt::Bgra8888).unwrap();
        src.data[0..4].copy_from_slice(&[1, 2, 3, 4]);
        let r = Rect::new(0, 0, 1, 1);
        assert!(dst.blit_from(&src, r));
        assert_eq!(&dst.data[0..4], &[1, 2, 3, 4]);
        assert_eq!(dst.dirty.len(), 1);
        assert!(!dst.blit_from(&src, Rect::new(0, 0, 9, 1)));
    }

    #[test]
    fn blit_rejects_format_mismatch() {
        let mut dst = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        let src = Frame::new(4, 4, PixelFmt::Rgb565).unwrap();
        assert!(!dst.blit_from(&src, Rect::new(0, 0, 1, 1)));
    }
}
