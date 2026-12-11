//! One-shot UI tasks driven by the shared frame clock.
//!
//! `UiTask` is intentionally command-based: it does not store closures, so the
//! task remains deterministic, inspectable and safe to run on both native and
//! Web event loops. The application receives due app commands through
//! [`crate::UiTree::drain_commands`]; node commands are dispatched as
//! [`crate::UiEvent::Action`].

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use crate::{Command, Json};

/// Cancellation state shared by a scheduled task and its caller.
///
/// A token is cheap to clone. Cancellation is monotonic: once cancelled, every
/// clone observes `true` forever.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    /// Create an active token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel the task linked to this token.
    ///
    /// Returns `true` only for the call that transitioned the token from active
    /// to cancelled.
    pub fn cancel(&self) -> bool {
        !self.cancelled.swap(true, Ordering::SeqCst)
    }

    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Handle for one scheduled [`UiTask`].
#[derive(Clone, Debug)]
pub struct Timer {
    id: u64,
    owner: Arc<()>,
    cancel: CancelToken,
    shared_cancel: Option<CancelToken>,
}

impl Timer {
    pub(crate) fn new(
        id: u64,
        owner: Arc<()>,
        cancel: CancelToken,
        shared_cancel: Option<CancelToken>,
    ) -> Self {
        Self {
            id,
            owner,
            cancel,
            shared_cancel,
        }
    }

    /// Stable identity assigned by `UiTree::schedule_task`.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn owner(&self) -> &Arc<()> {
        &self.owner
    }

    /// Cancel only this task.
    ///
    /// A shared token passed through [`UiTask::with_cancel_token`] is **not**
    /// cancelled here; other tasks using that token keep running.
    pub fn cancel(&self) -> bool {
        self.cancel.cancel()
    }

    /// Whether this task was cancelled directly or through its shared token.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
            || self
                .shared_cancel
                .as_ref()
                .is_some_and(CancelToken::is_cancelled)
    }

    /// Cancellation token shared with the scheduled task.
    ///
    /// Returns the shared token when one was supplied; cancelling that token
    /// cancels every task using it. Without a shared token this returns the
    /// task-local token.
    pub fn cancel_token(&self) -> CancelToken {
        self.shared_cancel.as_ref().unwrap_or(&self.cancel).clone()
    }
}

/// A one-shot command scheduled after a relative delay.
// 注意：不能 derive Clone。`cancel` 是任务级令牌，克隆两份任务后必须各自独立；
// 若共享它，取消其中一个克隆会顺带取消另一个。显式传入的 shared_cancel 才需要
// 在克隆间共享。
#[derive(Debug)]
pub struct UiTask {
    command: Command,
    delay: Duration,
    cancel: CancelToken,
    shared_cancel: Option<CancelToken>,
}

impl Clone for UiTask {
    fn clone(&self) -> Self {
        Self {
            command: self.command.clone(),
            delay: self.delay,
            cancel: CancelToken::new(),
            shared_cancel: self.shared_cancel.clone(),
        }
    }
}

impl UiTask {
    /// Schedule an application command after `delay`.
    pub fn app_after(delay: Duration, name: impl Into<String>, args: Json) -> Self {
        Self {
            command: Command::app(name, args),
            delay,
            cancel: CancelToken::new(),
            shared_cancel: None,
        }
    }

    /// Schedule a node action after `delay`.
    pub fn node_after(
        delay: Duration,
        target: impl Into<String>,
        action: impl Into<String>,
        args: Json,
    ) -> Self {
        Self {
            command: Command::node(target, action, args),
            delay,
            cancel: CancelToken::new(),
            shared_cancel: None,
        }
    }

    /// Attach a shared cancellation token.
    ///
    /// Every task using the same token is cancelled together when that token
    /// is cancelled. [`Timer::cancel`] still cancels only its own task.
    pub fn with_cancel_token(mut self, cancel: CancelToken) -> Self {
        self.shared_cancel = Some(cancel);
        self
    }

    /// Cancellation token attached to this task.
    pub fn cancel_token(&self) -> CancelToken {
        self.shared_cancel.as_ref().unwrap_or(&self.cancel).clone()
    }

    /// Relative delay from scheduling time.
    pub fn delay(&self) -> Duration {
        self.delay
    }

    pub(crate) fn into_parts(self) -> (Command, Duration, CancelToken, Option<CancelToken>) {
        (self.command, self.delay, self.cancel, self.shared_cancel)
    }
}

pub(crate) struct ScheduledTask {
    pub(crate) id: u64,
    pub(crate) remaining: Duration,
    pub(crate) command: Command,
    pub(crate) cancel: CancelToken,
    pub(crate) shared_cancel: Option<CancelToken>,
    /// 调度发生在当前帧内的哪个时间点之后。下一帧推进时只扣除调度之后的
    /// 实际经过时间，避免把调度前的事件等待/Host idle 回溯计入新任务。
    pub(crate) schedule_offset: Duration,
    /// 调度发生在哪一帧。只要对应的帧仍处于 active 状态，本帧的
    /// `tick_animations` 就会保留该标记；`end_frame` 或下一次
    /// `begin_frame` 后恢复推进。
    pub(crate) scheduled_frame: Option<u64>,
}

impl ScheduledTask {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
            || self
                .shared_cancel
                .as_ref()
                .is_some_and(CancelToken::is_cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_token_is_monotonic_and_idempotent() {
        let token = CancelToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        assert!(token.cancel());
        assert!(!token.cancel());
        assert!(clone.is_cancelled());
    }

    #[test]
    fn task_reports_its_delay_and_shared_token() {
        let token = CancelToken::new();
        let task = UiTask::node_after(Duration::from_millis(250), "target", "run", Json::Null)
            .with_cancel_token(token.clone());
        assert_eq!(task.delay(), Duration::from_millis(250));
        assert!(!task.cancel_token().is_cancelled());
        token.cancel();
        assert!(task.cancel_token().is_cancelled());
    }

    #[test]
    fn cloned_task_has_an_independent_local_cancel_token() {
        let task = UiTask::node_after(Duration::from_millis(10), "target", "run", Json::Null);
        let clone = task.clone();

        task.cancel_token().cancel();

        assert!(task.cancel_token().is_cancelled());
        assert!(
            !clone.cancel_token().is_cancelled(),
            "克隆任务不能共享任务级取消令牌"
        );
    }

    #[test]
    fn cloned_task_keeps_an_explicit_shared_cancel_token() {
        let token = CancelToken::new();
        let task = UiTask::node_after(Duration::from_millis(10), "target", "run", Json::Null)
            .with_cancel_token(token.clone());
        let clone = task.clone();

        token.cancel();

        assert!(task.cancel_token().is_cancelled());
        assert!(
            clone.cancel_token().is_cancelled(),
            "显式共享令牌仍应在克隆间共享"
        );
    }
}
