//! 有界队列：满了**丢最旧**，绝不阻塞生产者。
//!
//! 为什么不用 `tokio::mpsc`：它的 `try_send` 在满时丢的是**新**消息，
//! 而录制场景下最新的一条才最有价值（看的是"最后一帧飞机在哪"），
//! 所以这里手写一个 `VecDeque` + `Condvar`：
//!
//! * 生产者（tokio 任务）只做一次 `lock` + `push_back`，**不阻塞**；
//! * 消费者（专属写盘线程）`pop_blocking` 等条件变量；
//! * 满时 `pop_front` 掉最旧的一条并计数——和 server 里慢客户端 `Lagged` 的
//!   处理语义保持一致（PITFALLS F2：热路径禁止阻塞）。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};

struct State<T> {
    queue: VecDeque<T>,
    closed: bool,
}

pub(crate) struct BoundedRing<T> {
    state: Mutex<State<T>>,
    cv: Condvar,
    capacity: usize,
    dropped: AtomicU64,
}

impl<T> BoundedRing<T> {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(State {
                queue: VecDeque::with_capacity(capacity),
                closed: false,
            }),
            cv: Condvar::new(),
            capacity: capacity.max(1),
            dropped: AtomicU64::new(0),
        }
    }

    /// 互斥锁中毒时继续用内部数据：录制线程不该因为别人 panic 就丢数据。
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 非阻塞入队。返回 `true` 表示为了腾位置丢掉了最旧的一条。
    pub(crate) fn push(&self, value: T) -> bool {
        let mut st = self.lock();
        let mut dropped = false;
        if st.queue.len() >= self.capacity {
            st.queue.pop_front();
            dropped = true;
        }
        st.queue.push_back(value);
        drop(st);
        self.cv.notify_one();
        if dropped {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        dropped
    }

    /// 阻塞取出。队列空且已 `close()` 时返回 `None`（消费者退出信号）。
    pub(crate) fn pop_blocking(&self) -> Option<T> {
        let mut st = self.lock();
        loop {
            if let Some(v) = st.queue.pop_front() {
                return Some(v);
            }
            if st.closed {
                return None;
            }
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// 关闭：已入队的数据仍会被消费完（`pop_blocking` 先清空再返回 None）。
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.cv.notify_all();
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().queue.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_oldest_and_counts() {
        let r = BoundedRing::new(4);
        for i in 0..10u32 {
            r.push(i);
        }
        assert_eq!(r.len(), 4);
        assert_eq!(
            r.dropped(),
            6,
            "10 items into capacity 4 should drop the oldest 6"
        );
        r.close(); // 不关就一直阻塞在 pop_blocking 上（这本身是测试写错过一次的地方）
        // 留下来的必须是**最新**的 6..9
        let mut got = Vec::new();
        while let Some(v) = r.pop_blocking() {
            got.push(v);
        }
        assert_eq!(got, vec![6, 7, 8, 9]);
    }

    #[test]
    fn close_drains_then_stops() {
        let r = BoundedRing::new(8);
        r.push(1u8);
        r.push(2u8);
        r.close();
        assert_eq!(
            r.pop_blocking(),
            Some(1),
            "close should still drain queued items first"
        );
        assert_eq!(r.pop_blocking(), Some(2));
        assert_eq!(r.pop_blocking(), None);
    }
}
