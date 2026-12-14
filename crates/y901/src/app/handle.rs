//! 可交给后台线程的应用消息句柄。
//!
//! 外部队列与唤醒器共享在一个 `Mutex` 中。实现只在很短的临界区内访问共享
//! 状态；`App::update` 与 `Waker::wake` 都不会在持有该锁时执行。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use y901_runtime::Waker;

/// 外部队列容量。
///
/// 队列满时采用 drop-newest：丢弃新消息并累计到 [`CxHandle::dropped`]，
/// 已有消息保持不变。
pub const EXTERNAL_MESSAGE_CAPACITY: usize = 4096;

/// 每次 `Host::idle` 最多处理的外部消息数。
///
/// 达到预算后若仍有积压，宿主会再唤醒一次，把剩余消息留到后续帧处理。
pub const EXTERNAL_MESSAGE_BUDGET: usize = 1024;

pub(super) struct ExternalState<M> {
    pub(super) messages: VecDeque<M>,
    pub(super) redraw: bool,
    pub(super) dropped: u64,
    pub(super) waker: Option<Arc<dyn Waker>>,
}

impl<M> ExternalState<M> {
    pub(super) fn new() -> Self {
        Self {
            messages: VecDeque::new(),
            redraw: false,
            dropped: 0,
            waker: None,
        }
    }

    pub(super) fn take_batch(&mut self, budget: usize) -> ExternalBatch<M> {
        let redraw = self.redraw;
        let take = budget.min(self.messages.len());
        let messages = self.messages.drain(..take).collect();
        let backlog = !self.messages.is_empty();
        if !backlog {
            self.redraw = false;
        }
        ExternalBatch {
            messages,
            redraw,
            backlog,
        }
    }

    pub(super) fn has_messages(&self) -> bool {
        !self.messages.is_empty()
    }
}

pub(super) struct ExternalBatch<M> {
    pub(super) messages: Vec<M>,
    pub(super) redraw: bool,
    pub(super) backlog: bool,
}

pub(super) fn lock_external<M>(
    shared: &Mutex<ExternalState<M>>,
) -> MutexGuard<'_, ExternalState<M>> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 可从后台线程向应用投递消息的句柄。
///
/// 通过 [`Cx::handle`](super::Cx::handle) 获取。句柄是 `Clone + Send + Sync`，
/// 但消息类型必须满足 `Send + 'static`。队列有界且从不阻塞发送方；满时丢弃
/// 新消息并累计丢弃计数。
pub struct CxHandle<M: Send + 'static> {
    shared: Arc<Mutex<ExternalState<M>>>,
}

impl<M: Send + 'static> Clone for CxHandle<M> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<M: Send + 'static> CxHandle<M> {
    pub(super) fn new(shared: Arc<Mutex<ExternalState<M>>>) -> Self {
        Self { shared }
    }

    /// 投递一条消息并请求重建界面。
    ///
    /// 成功入队时返回 `true`。队列满时丢弃这条消息、累计
    /// [`CxHandle::dropped`] 并返回 `false`，已有消息不受影响。
    ///
    /// 成功入队后会唤醒已附加的 `Waker`；`wake()` 在共享锁释放后调用。
    pub fn send(&self, msg: M) -> bool {
        let waker = {
            let mut shared = lock_external(&self.shared);
            if shared.messages.len() >= EXTERNAL_MESSAGE_CAPACITY {
                shared.dropped = shared.dropped.saturating_add(1);
                return false;
            }
            shared.messages.push_back(msg);
            shared.redraw = true;
            shared.waker.clone()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        true
    }

    /// 投递一条消息，但不因为这条消息请求重建界面。
    ///
    /// 成功入队时返回 `true`。队列满时采用与 [`CxHandle::send`] 相同的
    /// drop-newest 策略。消息仍会唤醒已附加的 `Waker`，以便宿主处理状态；
    /// 只有显式重绘请求或其它重建来源才会刷新 view。
    pub fn send_without_redraw(&self, msg: M) -> bool {
        let waker = {
            let mut shared = lock_external(&self.shared);
            if shared.messages.len() >= EXTERNAL_MESSAGE_CAPACITY {
                shared.dropped = shared.dropped.saturating_add(1);
                return false;
            }
            shared.messages.push_back(msg);
            shared.waker.clone()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        true
    }

    /// 返回因队列满而丢弃的消息累计数。
    ///
    /// 计数在句柄的所有克隆之间共享；达到 `u64::MAX` 后饱和，不回绕。
    pub fn dropped(&self) -> u64 {
        lock_external(&self.shared).dropped
    }
}
