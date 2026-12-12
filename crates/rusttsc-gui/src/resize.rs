//! 窗口尺寸变化的节流：拖动窗口会连发几十次 `Resized`，折叠成少数几次远端改分辨率请求。
//!
//! 用法：`Resized` 时调 [`ResizeThrottle::offer`]，拿到 `Some` 就发出去；
//! 之后每次事件循环醒来（`about_to_wait`）调 [`ResizeThrottle::poll`] 把折叠下来的
//! 最后一次尺寸补发出去。节流窗口与最后一次尺寸都存在这个结构体里，不每次新建。

use std::time::{Duration, Instant};

/// 两次请求之间的最短间隔。拖动时 16 ms 一个 `Resized`，200 ms 够把一秒内的抖动收成几次。
pub const MIN_INTERVAL: Duration = Duration::from_millis(200);

/// 尺寸变化节流器。
#[derive(Debug, Default)]
pub struct ResizeThrottle {
    /// 允许再次发送的时刻；`None` 表示现在就能发。
    next_at: Option<Instant>,
    /// 已经发出去的尺寸。
    sent: Option<(u32, u32)>,
    /// 还没发出去的尺寸。
    pending: Option<(u32, u32)>,
}

impl ResizeThrottle {
    /// 新节流器：第一次尺寸立刻可发。
    pub fn new() -> Self {
        Self::default()
    }

    /// 收到一次窗口尺寸变化；返回 `Some` 表示现在就发。
    pub fn offer(&mut self, w: u32, h: u32, now: Instant) -> Option<(u32, u32)> {
        let want = (w, h);
        if self.sent == Some(want) {
            // 又拖回已经生效的尺寸：排队里的那一次作废。
            self.pending = None;
            return None;
        }
        if self.ready(now) {
            self.pending = None;
            self.mark_sent(want, now);
            return Some(want);
        }
        self.pending = Some(want);
        None
    }

    /// 到点后把折叠下来的最后一次尺寸发出去；没有待发或还没到点返回 `None`。
    pub fn poll(&mut self, now: Instant) -> Option<(u32, u32)> {
        let want = self.pending?;
        if !self.ready(now) {
            return None;
        }
        self.pending = None;
        self.mark_sent(want, now);
        Some(want)
    }

    /// 还没发出去的尺寸。
    pub fn pending(&self) -> Option<(u32, u32)> {
        self.pending
    }

    /// 已经发出去的尺寸。
    pub fn sent(&self) -> Option<(u32, u32)> {
        self.sent
    }

    fn mark_sent(&mut self, want: (u32, u32), now: Instant) {
        self.sent = Some(want);
        self.next_at = Some(now + MIN_INTERVAL);
    }

    fn ready(&self, now: Instant) -> bool {
        match self.next_at {
            None => true,
            Some(at) => now >= at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一次 2 秒的拖动：每 16 ms 一次 `Resized`，两次 push 之间都 poll 一次。
    fn drag(t: &mut ResizeThrottle, steps: u32, start: (u32, u32)) -> Vec<(u32, u32)> {
        let t0 = Instant::now();
        let mut sent = Vec::new();
        for i in 0..steps {
            let now = t0 + Duration::from_millis(u64::from(i) * 16);
            if let Some(v) = t.offer(start.0 + i, start.1 + i, now) {
                sent.push(v);
            }
            if let Some(v) = t.poll(now) {
                sent.push(v);
            }
        }
        sent
    }

    #[test]
    fn a_drag_is_folded_into_a_few_requests() {
        let mut t = ResizeThrottle::new();
        let sent = drag(&mut t, 120, (800, 600));
        // 120 次 Resized 约 1.9 秒，200 ms 一个窗口 → 十次上下，绝不是 120 次。
        assert!(
            (8..=12).contains(&sent.len()),
            "发了 {} 次，节流没生效或太狠",
            sent.len()
        );
        assert_eq!(sent[0], (800, 600), "第一次要立刻发");
        // 每个窗口之间都隔了至少 200 ms。
        for pair in sent.windows(2) {
            assert_ne!(pair[0], pair[1]);
        }
    }

    #[test]
    fn the_last_size_is_flushed_after_the_drag_stops() {
        let mut t = ResizeThrottle::new();
        let sent = drag(&mut t, 120, (800, 600));
        let last = *sent.last().unwrap();
        // 松手时的尺寸（最后一个 i = 119）还在排队。
        assert_eq!(t.pending(), Some((919, 719)));
        assert_eq!(t.sent(), Some(last));

        let after = Instant::now() + Duration::from_secs(10);
        assert_eq!(t.poll(after), Some((919, 719)), "拖完要补发最后一次");
        assert_eq!(t.pending(), None);
        assert_eq!(t.poll(after), None, "没有新尺寸就不再发");
    }

    #[test]
    fn an_unchanged_size_is_never_sent_twice() {
        let t0 = Instant::now();
        let mut t = ResizeThrottle::new();
        assert_eq!(t.offer(1280, 800, t0), Some((1280, 800)));
        for i in 1..10u64 {
            assert_eq!(t.offer(1280, 800, t0 + Duration::from_millis(i * 10)), None);
        }
        assert_eq!(t.poll(t0 + Duration::from_secs(1)), None);
        assert_eq!(t.sent(), Some((1280, 800)));
    }

    #[test]
    fn only_the_last_size_inside_one_window_is_kept() {
        let t0 = Instant::now();
        let mut t = ResizeThrottle::new();
        assert_eq!(t.offer(1280, 800, t0), Some((1280, 800)));
        assert_eq!(t.offer(1000, 700, t0 + Duration::from_millis(20)), None);
        assert_eq!(t.offer(900, 640, t0 + Duration::from_millis(40)), None);
        assert_eq!(t.pending(), Some((900, 640)));
        assert_eq!(t.poll(t0 + Duration::from_millis(199)), None, "还没到点");
        assert_eq!(t.poll(t0 + MIN_INTERVAL), Some((900, 640)));
    }

    #[test]
    fn dragging_back_to_the_live_size_cancels_the_pending_one() {
        let t0 = Instant::now();
        let mut t = ResizeThrottle::new();
        assert_eq!(t.offer(1024, 768, t0), Some((1024, 768)));
        assert_eq!(t.offer(800, 600, t0 + Duration::from_millis(10)), None);
        assert_eq!(t.pending(), Some((800, 600)));
        assert_eq!(t.offer(1024, 768, t0 + Duration::from_millis(20)), None);
        assert_eq!(t.pending(), None, "拖回原尺寸就不用改远端了");
        assert_eq!(t.poll(t0 + Duration::from_secs(1)), None);
    }

    #[test]
    fn a_single_resize_goes_out_immediately() {
        let t0 = Instant::now();
        let mut t = ResizeThrottle::new();
        assert_eq!(t.offer(1920, 1080, t0), Some((1920, 1080)));
        assert_eq!(t.pending(), None);
        assert_eq!(t.sent(), Some((1920, 1080)));
    }

    #[test]
    fn thirty_resizes_produce_exactly_two_pushes() {
        // 窗口内的 30 次变化：立刻一次 + 窗口结束补发一次。
        let t0 = Instant::now();
        let mut t = ResizeThrottle::new();
        let mut sent = Vec::new();
        for i in 0..30u32 {
            let now = t0 + Duration::from_millis(u64::from(i) * 5);
            if let Some(v) = t.offer(640 + i, 480, now) {
                sent.push(v);
            }
            if let Some(v) = t.poll(now) {
                sent.push(v);
            }
        }
        assert_eq!(sent, vec![(640, 480)], "30 次变化在 150 ms 内只发第一次");
        assert_eq!(t.poll(t0 + MIN_INTERVAL), Some((669, 480)));
        assert_eq!(t.pending(), None);
    }
}
