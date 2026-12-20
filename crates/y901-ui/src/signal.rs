//! 极轻量响应式：`Signal<T>` + 失效队列。
//!
//! 设计取舍：**Signal 不认识 UiTree**。
//! - Signal 只持有值 + 订阅者名单；
//! - 值变化时把"订阅者 id"推进一个共享的失效队列（`Invalidation`）；
//! - UiTree 在每帧开始时排空队列，把这些节点标脏并重算布局。
//!
//! 这样数据层（业务）和视图层（框架）互不依赖，业务代码只写 `signal.set(x)`。

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

#[derive(Default)]
struct BatchState {
    depth: usize,
    flushing: bool,
    pending: Vec<Box<dyn FnOnce()>>,
}

thread_local! {
    static BATCH_STATE: RefCell<BatchState> = RefCell::new(BatchState::default());
}

/// 批处理作用域：期间的 `Signal` / `State` 变更会合并到作用域末尾统一入队。
///
/// 嵌套调用只在最外层退出时刷新；回调 panic 时清空尚未提交的通知，
/// 但批处理深度会恢复，避免线程局部状态永久卡在批处理中。
pub fn batch<R>(f: impl FnOnce() -> R) -> R {
    BATCH_STATE.with(|state| {
        if let Ok(mut state) = state.try_borrow_mut() {
            state.depth += 1;
        }
    });
    let guard = BatchGuard;
    let output = f();
    drop(guard);
    output
}

struct BatchGuard;

impl Drop for BatchGuard {
    fn drop(&mut self) {
        let should_flush = BATCH_STATE.with(|state| {
            let Ok(mut state) = state.try_borrow_mut() else {
                return false;
            };
            state.depth = state.depth.saturating_sub(1);
            if state.depth != 0 {
                return false;
            }
            if std::thread::panicking() {
                state.pending.clear();
                return false;
            }
            true
        });
        if should_flush {
            flush_batch();
        }
    }
}

fn enqueue_action(action: Box<dyn FnOnce()>) {
    let mut action = Some(action);
    let _queued = BATCH_STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return false;
        };
        if state.depth > 0 || state.flushing {
            if let Some(action) = action.take() {
                state.pending.push(action);
            }
            return true;
        }
        false
    });
    if let Some(action) = action {
        action();
    }
}

fn flush_batch() {
    let started = BATCH_STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return false;
        };
        if state.flushing {
            return false;
        }
        state.flushing = true;
        true
    });
    if !started {
        return;
    }
    struct FlushGuard;
    impl Drop for FlushGuard {
        fn drop(&mut self) {
            BATCH_STATE.with(|state| {
                if let Ok(mut state) = state.try_borrow_mut() {
                    state.flushing = false;
                    if std::thread::panicking() {
                        state.pending.clear();
                    }
                }
            });
        }
    }
    let _guard = FlushGuard;
    loop {
        let pending = BATCH_STATE.with(|state| {
            let Ok(mut state) = state.try_borrow_mut() else {
                return Vec::new();
            };
            std::mem::take(&mut state.pending)
        });
        if pending.is_empty() {
            break;
        }
        for action in pending {
            action();
        }
    }
}

type WakeHook = Rc<dyn Fn()>;

/// 失效队列：订阅者 id 的去重集合。
#[derive(Clone, Default)]
pub struct Invalidation {
    inner: Rc<RefCell<BTreeSet<String>>>,
    /// 首次入队（队列从空变非空）时的唤醒钩子。
    ///
    /// 钩子由宿主注入（如事件循环的 `Waker`），让 UI 线程上的 Signal/State
    /// 变化不必等到下一帧轮询就能被调度。`UiTree` 本身不认识运行时类型，
    /// 因此这里只保存一个无参回调。
    waker: Rc<RefCell<Option<WakeHook>>>,
}

impl Invalidation {
    /// 新建空队列（通常由 `UiTree` 持有，组件通过 `MountCtx` 拿到 clone）。
    ///
    /// 返回：与其它 clone 共享同一底层集合的句柄。
    pub fn new() -> Self {
        Self::default()
    }

    /// 把一个 id 推进队列（**去重**：同一帧内重复推只保留一份）。
    ///
    /// 输入：owner id。返回：无。副作用：加入集合；不触发任何重绘。
    /// 失败：无。注意它只登记"谁失效了"，真正标脏在 `drain` 之后由框架做。
    pub fn push(&self, id: impl Into<String>) {
        let became_non_empty = {
            let mut set = self.inner.borrow_mut();
            let was_empty = set.is_empty();
            set.insert(id.into());
            was_empty
        };
        if became_non_empty {
            let waker = self.waker.borrow().clone();
            if let Some(waker) = waker {
                waker();
            }
        }
    }

    /// 安装/清除唤醒钩子（`None` 清除）。
    ///
    /// 钩子在队列从空变为非空时调用一次；同一批尚未 drain 的重复入队不会
    /// 重复唤醒。钩子应只做"唤醒事件循环"这类轻量操作，不得重入 UI 树。
    pub fn set_wake_hook(&self, hook: Option<Rc<dyn Fn()>>) {
        *self.waker.borrow_mut() = hook;
    }

    /// 取走全部待处理 id（框架每帧调用一次）。
    pub fn drain(&self) -> Vec<String> {
        let mut set = self.inner.borrow_mut();
        let out: Vec<String> = set.iter().cloned().collect();
        set.clear();
        out
    }

    /// 队列是否为空（没有待处理的失效）。
    ///
    /// 返回：`true` = 自上次 `drain` 以来没有任何变化。无副作用。
    pub fn is_empty(&self) -> bool {
        self.inner.borrow().is_empty()
    }

    /// 队列里待处理的 id 数量（诊断用）。
    ///
    /// 返回：去重后的个数。无副作用。
    /// 注意：这是"本帧有多少个节点需要重新检查"，不是"发生了几次 set"。
    pub fn len(&self) -> usize {
        self.inner.borrow().len()
    }

    /// 取消某个待处理 id（例如在布局前撤销一次旧失效）。
    pub fn remove(&self, id: &str) -> bool {
        self.inner.borrow_mut().remove(id)
    }

    /// 清空全部待处理失效，返回清空前的数量。
    pub fn clear(&self) -> usize {
        let mut set = self.inner.borrow_mut();
        let count = set.len();
        set.clear();
        count
    }
}

/// 一个可观察的值。
pub struct Signal<T> {
    value: Rc<RefCell<T>>,
    revision: Rc<Cell<u64>>,
    listeners: Rc<RefCell<Vec<Listener>>>,
    next_listener_id: Rc<Cell<u64>>,
}

#[derive(Clone)]
struct Listener {
    id: u64,
    owner: String,
    queue: Invalidation,
}

/// 可取消的订阅句柄。丢弃即取消本次订阅。
pub struct Subscription {
    listeners: Rc<RefCell<Vec<Listener>>>,
    id: u64,
    active: bool,
}

impl Subscription {
    /// 本次订阅的唯一代号（在同一个 `Signal` 内单调递增）。
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 显式取消订阅；等价于丢弃句柄。
    pub fn cancel(mut self) {
        self.cancel_inner();
    }

    /// 订阅是否仍然存在（可能已被 `unsubscribe(owner)` 移除）。
    pub fn is_active(&self) -> bool {
        self.active && self.listeners.borrow().iter().any(|l| l.id == self.id)
    }

    fn cancel_inner(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.listeners.borrow_mut().retain(|l| l.id != self.id);
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.cancel_inner();
    }
}

impl<T: Clone> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            revision: self.revision.clone(),
            listeners: self.listeners.clone(),
            next_listener_id: self.next_listener_id.clone(),
        }
    }
}

impl<T: Clone + 'static> Signal<T> {
    /// 新建一个信号，初始值 `value`，无订阅者。
    ///
    /// 返回：可 `clone()` 的句柄（clone 共享同一份值与订阅表，不是深拷贝）。
    /// 副作用：无。失败：无。
    pub fn new(value: T) -> Self {
        Self {
            value: Rc::new(RefCell::new(value)),
            revision: Rc::new(Cell::new(0)),
            listeners: Rc::new(RefCell::new(Vec::new())),
            next_listener_id: Rc::new(Cell::new(1)),
        }
    }

    /// 当前值 revision；每次真实写入（含 `replace` / `update`）递增。
    pub fn revision(&self) -> u64 {
        self.revision.get()
    }

    /// 读当前值的**克隆**。
    ///
    /// 返回：值的副本（`T: Clone`，因此每次读都复制——大对象请用 `update` 就地改）。
    /// 副作用：无。失败：无。
    pub fn get(&self) -> T {
        self.value.borrow().clone()
    }

    /// 写入新值；**只有真的变了**才通知（避免无意义重绘）。
    ///
    /// 输入：新值；比较用 `PartialEq`。
    /// 返回：`true` = 值变了并已通知订阅者；`false` = 值相同，什么都没发生。
    /// 副作用：值变化时把每个订阅者的 id 推进各自失效队列（不直接重绘）。
    pub fn set(&self, value: T) -> bool
    where
        T: PartialEq,
    {
        {
            let mut slot = self.value.borrow_mut();
            if *slot == value {
                return false;
            }
            *slot = value;
        }
        self.revision.set(self.revision.get().wrapping_add(1));
        self.notify();
        true
    }

    /// 无条件写入并通知（值不实现 `PartialEq` 时用）。
    ///
    /// 输入：新值。返回：无。
    /// 副作用：**即使值相同也会通知**——订阅者会收到一次无意义的失效。
    /// 失败：无。适用场景：类型没有 `PartialEq`，或"相同值也需要刷新"的显式语义。
    pub fn replace(&self, value: T) {
        *self.value.borrow_mut() = value;
        self.revision.set(self.revision.get().wrapping_add(1));
        self.notify();
    }

    /// 就地修改并通知（避免为大对象做一次克隆）。
    ///
    /// 输入：`f`（拿到 `&mut T`）。返回：无。
    /// 副作用：无条件通知订阅者（哪怕 `f` 什么都没改）。
    ///
    /// 重入语义：回调期间不持有 `RefCell` 可变借用，因此可以安全调用
    /// `get()` / `set()` / 嵌套 `update()`。若回调期间信号被重入修改，
    /// 重入写入胜出，外层候选值不会覆盖更新后的值。
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        let revision_before = self.revision.get();
        let mut candidate = self.get();
        f(&mut candidate);
        let mut slot = self.value.borrow_mut();
        if self.revision.get() != revision_before {
            return;
        }
        *slot = candidate;
        drop(slot);
        self.revision.set(self.revision.get().wrapping_add(1));
        self.notify();
    }

    /// 登记订阅者：值变化时把 `owner` 推进 `queue`。
    ///
    /// 输入：`owner`（通常是节点 id）、`queue`（`MountCtx::invalidation`）。
    /// 返回：无。副作用：加入订阅表；**同一 owner 重复订阅会覆盖队列而非重复登记**。
    /// 时机：只在 `on_mount` 里调（框架此时才提供 `MountCtx`）。
    pub fn subscribe(&self, owner: impl Into<String>, queue: Invalidation) {
        self.install_listener(owner.into(), queue);
    }

    /// 登记可取消订阅：返回句柄，丢弃或调用 `cancel()` 即移除本次订阅。
    pub fn subscribe_guard(&self, owner: impl Into<String>, queue: Invalidation) -> Subscription {
        let owner = owner.into();
        let id = self.install_listener(owner, queue);
        Subscription {
            listeners: Rc::clone(&self.listeners),
            id,
            active: true,
        }
    }

    fn install_listener(&self, owner: String, queue: Invalidation) -> u64 {
        let id = self.next_listener_id.get();
        self.next_listener_id.set(id.wrapping_add(1).max(1));
        let mut list = self.listeners.borrow_mut();
        // 同一 owner 重新订阅视为替换：分配新 token，旧订阅句柄失效，
        // 之后丢弃旧句柄不会误删新订阅。
        list.retain(|l| l.owner != owner);
        list.push(Listener { id, owner, queue });
        id
    }

    /// 取消订阅（按 owner 精确匹配）。
    ///
    /// 输入：`owner`。返回：无。
    /// 副作用：从订阅表移除；owner 不存在时是 no-op（幂等）。
    /// 时机：`on_unmount` 里调，否则节点销毁后仍会被推进失效队列（泄漏 + 无意义失效）。
    pub fn unsubscribe(&self, owner: &str) {
        self.listeners.borrow_mut().retain(|l| l.owner != owner);
    }

    /// 当前订阅者数量（诊断用）。
    ///
    /// 返回：订阅表长度。无副作用。
    /// 注意：它**不**区分 owner 是否还活着——节点被 `remove_node` 删除时
    /// 若没走 `on_unmount`，这里的计数会偏高。
    pub fn subscriber_count(&self) -> usize {
        self.listeners.borrow().len()
    }

    fn notify(&self) {
        let snapshot: Vec<Listener> = self.listeners.borrow().clone();
        for listener in snapshot {
            let listeners = Rc::clone(&self.listeners);
            let id = listener.id;
            let owner = listener.owner;
            let queue = listener.queue;
            enqueue_action(Box::new(move || {
                // 不长期持有订阅表借用：队列的 wake 钩子可能重入订阅/取消。
                let active = listeners.borrow().iter().any(|l| l.id == id);
                if active {
                    queue.push(owner);
                }
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_twice_with_same_value_does_not_notify() {
        let q = Invalidation::new();
        let sig = Signal::new(1u32);
        sig.subscribe("a", q.clone());

        assert!(sig.set(2));
        assert_eq!(q.len(), 1);

        q.drain();
        assert!(!sig.set(2), "同值不应触发");
        assert!(q.is_empty());
    }

    #[test]
    fn unsubscribe_stops_notifications() {
        let q = Invalidation::new();
        let sig = Signal::new("x".to_string());
        sig.subscribe("a", q.clone());
        sig.unsubscribe("a");

        sig.set("y".to_string());
        assert!(q.is_empty());
        assert_eq!(sig.subscriber_count(), 0);
    }

    #[test]
    fn multiple_subscribers_all_get_notified() {
        let q = Invalidation::new();
        let sig = Signal::new(0u32);
        sig.subscribe("a", q.clone());
        sig.subscribe("b", q.clone());

        sig.set(1);
        let mut ids = q.drain();
        ids.sort();
        assert_eq!(ids, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn drain_clears_queue() {
        let q = Invalidation::new();
        q.push("a");
        q.push("a");
        assert_eq!(q.len(), 1, "重复 id 去重");
        assert_eq!(q.drain().len(), 1);
        assert!(q.is_empty());
    }

    #[test]
    fn wake_hook_fires_once_per_empty_to_non_empty_transition() {
        let q = Invalidation::new();
        let wakes = Rc::new(std::cell::Cell::new(0));
        let wakes_for_hook = Rc::clone(&wakes);
        q.set_wake_hook(Some(Rc::new(move || {
            wakes_for_hook.set(wakes_for_hook.get() + 1);
        })));

        q.push("a");
        q.push("b");
        assert_eq!(wakes.get(), 1, "同一批 pending 只唤醒一次");

        let drained = q.drain();
        assert_eq!(drained.len(), 2);

        q.push("c");
        assert_eq!(wakes.get(), 2, "队列排空后的下一次变化应再次唤醒");

        q.set_wake_hook(None);
        q.drain();
        q.push("d");
        assert_eq!(wakes.get(), 2, "清除钩子后不再唤醒");
    }

    #[test]
    fn revision_tracks_only_real_mutations() {
        let sig = Signal::new(1u32);
        assert_eq!(sig.revision(), 0);
        assert!(sig.set(2));
        assert_eq!(sig.revision(), 1);
        assert!(!sig.set(2));
        assert_eq!(sig.revision(), 1, "同值写入不推进 revision");
        sig.replace(2);
        assert_eq!(sig.revision(), 2, "replace 无条件推进 revision");
        sig.update(|value| *value += 1);
        assert_eq!(sig.get(), 3);
        assert_eq!(sig.revision(), 3);
    }

    #[test]
    fn subscription_guard_cancels_and_old_guard_cannot_remove_replacement() {
        let q = Invalidation::new();
        let sig = Signal::new(0u32);
        let first = sig.subscribe_guard("a", q.clone());
        assert!(first.is_active());

        let second = sig.subscribe_guard("a", q.clone());
        assert!(!first.is_active(), "同 owner 重新订阅后旧 token 失效");
        assert!(second.is_active());

        first.cancel();
        assert!(second.is_active(), "取消旧句柄不得移除新订阅");
        sig.set(1);
        assert_eq!(q.drain(), vec!["a".to_string()]);

        second.cancel();
        sig.set(2);
        assert!(q.is_empty());
        assert_eq!(sig.subscriber_count(), 0);
    }

    #[test]
    fn reentrant_update_is_safe_and_inner_mutation_wins() {
        let sig = Signal::new(1u32);
        sig.update(|value| {
            let seen = sig.get();
            assert_eq!(seen, 1, "回调期间不得持有 RefCell 可变借用");
            *value = 99;
            sig.set(7);
        });
        assert_eq!(sig.get(), 7, "重入 set 必须胜出，外层次级候选不得覆盖");
        assert_eq!(sig.revision(), 1);

        sig.update(|value| *value += 1);
        assert_eq!(sig.get(), 8);
        assert_eq!(sig.revision(), 2);
    }

    #[test]
    fn wake_hook_can_reenter_subscribe_and_unsubscribe_without_panicking() {
        let q = Invalidation::new();
        let sig = Signal::new(0u32);
        let sig_for_hook = sig.clone();
        let q_for_hook = q.clone();
        let first = sig.subscribe_guard("a", q.clone());
        let wake_calls = Rc::new(std::cell::Cell::new(0));
        let calls = Rc::clone(&wake_calls);
        q.set_wake_hook(Some(Rc::new(move || {
            calls.set(calls.get() + 1);
            sig_for_hook.unsubscribe("a");
            let _ = sig_for_hook.subscribe_guard("b", q_for_hook.clone());
        })));

        sig.set(1);
        assert_eq!(wake_calls.get(), 1);
        assert_eq!(q.drain(), vec!["a".to_string()]);
        assert!(!first.is_active());
    }

    #[test]
    fn batch_defers_notifications_until_outermost_scope_exits() {
        let q = Invalidation::new();
        let sig = Signal::new(0u32);
        sig.subscribe("a", q.clone());
        let wakes = Rc::new(std::cell::Cell::new(0));
        let wakes_for_hook = Rc::clone(&wakes);
        q.set_wake_hook(Some(Rc::new(move || {
            wakes_for_hook.set(wakes_for_hook.get() + 1);
        })));

        batch(|| {
            sig.set(1);
            sig.set(2);
            assert!(q.is_empty(), "批处理内不得提前写入失效队列");
            assert_eq!(wakes.get(), 0);
            batch(|| {
                sig.set(3);
                assert!(q.is_empty());
            });
            assert!(q.is_empty(), "内层批处理退出时仍处在外层批处理中");
        });
        assert_eq!(sig.get(), 3);
        assert_eq!(q.drain(), vec!["a".to_string()]);
        assert_eq!(wakes.get(), 1, "合并后只唤醒一次");
    }

    #[test]
    fn batch_recovers_from_panic_and_discards_pending_notifications() {
        let q = Invalidation::new();
        let sig = Signal::new(0u32);
        sig.subscribe("a", q.clone());
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            batch(|| {
                sig.set(1);
                panic!("boom");
            });
        }));
        assert!(outcome.is_err());
        assert!(q.is_empty(), "panic 时丢弃未提交通知");

        // 线程局部批处理状态必须已恢复：后续 batch 仍能正常提交。
        batch(|| {
            sig.set(2);
            assert!(q.is_empty());
        });
        assert_eq!(q.drain(), vec!["a".to_string()]);
    }
}
