//! 回放时间轴控制（`proto/replay.md`）。
//!
//! 放在 `server` 而不是 `gcsd`，是因为**控制帧由 WebSocket 侧处理**，
//! 而回放循环在 `gcsd`。两端共享同一份状态，但 server 不能反向依赖 gcsd。

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct ReplayState {
    pub playing: bool,
    pub rate: f32,
    /// 当前播放位置（相对片段起点的纳秒）
    pub position_ns: u64,
    pub duration_ns: u64,
    pub frames: usize,
}

pub struct ReplayCtl {
    inner: Mutex<Inner>,
    duration_ns: u64,
    frames: usize,
}

struct Inner {
    playing: bool,
    rate: f32,
    position_ns: u64,
    /// 待处理的跳转；回放循环取走并执行
    seek: Option<u64>,
}

/// 允许的倍速范围。上限 8 倍：再快的话 10 Hz 的录制动起来像跳帧。
pub const MIN_RATE: f32 = 0.1;
pub const MAX_RATE: f32 = 8.0;

impl ReplayCtl {
    pub fn new(duration_ns: u64, frames: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                playing: false,
                rate: 1.0,
                position_ns: 0,
                seek: None,
            }),
            duration_ns,
            frames,
        })
    }

    pub async fn snapshot(&self) -> ReplayState {
        let g = self.inner.lock().await;
        ReplayState {
            playing: g.playing,
            rate: g.rate,
            position_ns: g.position_ns,
            duration_ns: self.duration_ns,
            frames: self.frames,
        }
    }

    pub async fn play(&self) {
        let mut g = self.inner.lock().await;
        // 播到末尾再按播放：从头开始（用户预期是"重播"，不是"什么都不发生"）
        if g.position_ns >= self.duration_ns {
            g.position_ns = 0;
            g.seek = Some(0);
        }
        g.playing = true;
    }

    pub async fn pause(&self) {
        self.inner.lock().await.playing = false;
    }

    pub async fn set_rate(&self, rate: f32) -> f32 {
        let mut g = self.inner.lock().await;
        g.rate = rate.clamp(MIN_RATE, MAX_RATE);
        g.rate
    }

    pub async fn seek(&self, t_ns: u64) {
        let mut g = self.inner.lock().await;
        let t = t_ns.min(self.duration_ns);
        g.position_ns = t;
        g.seek = Some(t);
    }

    /// 回放循环取走待执行的跳转。
    pub async fn take_seek(&self) -> Option<u64> {
        self.inner.lock().await.seek.take()
    }

    /// 推进时钟；返回推进后的位置。暂停时原地不动。
    pub async fn advance(&self, wall_dt: Duration) -> u64 {
        let mut g = self.inner.lock().await;
        if g.playing {
            let step = (wall_dt.as_nanos() as f64 * f64::from(g.rate)) as u64;
            g.position_ns = g.position_ns.saturating_add(step).min(self.duration_ns);
        }
        g.position_ns
    }

    pub async fn set_position(&self, pos_ns: u64) {
        let mut g = self.inner.lock().await;
        g.position_ns = pos_ns.min(self.duration_ns);
    }

    pub async fn position(&self) -> u64 {
        self.inner.lock().await.position_ns
    }

    pub async fn is_playing(&self) -> bool {
        self.inner.lock().await.playing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn advance_only_when_playing() {
        let ctl = ReplayCtl::new(1_000_000_000, 10);
        assert_eq!(ctl.advance(Duration::from_millis(100)).await, 0);
        ctl.play().await;
        let p = ctl.advance(Duration::from_millis(100)).await;
        assert!(p > 0);
    }

    #[tokio::test]
    async fn rate_scales_and_clamps() {
        let ctl = ReplayCtl::new(1_000_000_000, 10);
        assert_eq!(ctl.set_rate(100.0).await, MAX_RATE);
        assert_eq!(ctl.set_rate(0.001).await, MIN_RATE);
    }

    #[tokio::test]
    async fn seek_is_clamped_and_queued_once() {
        let ctl = ReplayCtl::new(1_000, 10);
        ctl.seek(10_000).await;
        assert_eq!(ctl.position().await, 1_000, "should be clamped to duration");
        assert_eq!(ctl.take_seek().await, Some(1_000));
        assert_eq!(ctl.take_seek().await, None, "should only be taken once");
    }

    #[tokio::test]
    async fn play_at_end_restarts() {
        let ctl = ReplayCtl::new(100, 10);
        ctl.seek(100).await;
        ctl.play().await;
        assert_eq!(
            ctl.position().await,
            0,
            "playing after reaching the end should restart from the beginning"
        );
    }
}
