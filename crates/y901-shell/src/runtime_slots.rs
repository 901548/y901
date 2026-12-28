//! Transactional runtime-slot reservation for the wasm entry points.
//!
//! The browser registry used to do "check duplicate -> create DOM resources ->
//! register". A failure in the middle left listeners/IME/ARIA DOM behind, and
//! two entry points could both observe a free slot before either registered.
//! This module makes the slot atomic: callers reserve first, perform fallible
//! work, then commit the finished runtime. Dropping a guard before commit
//! releases the reservation.
//!
//! The table is thread-local because wasm is single-threaded. It deliberately
//! contains no `wasm-bindgen` types so the transaction itself is unit-testable
//! on the host.

use std::cell::RefCell;

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlotKey {
    runtime_id: String,
    canvas_id: String,
}

#[derive(Default)]
struct SlotTable {
    active: Vec<SlotKey>,
    pending: Vec<(u64, SlotKey)>,
    next_token: u64,
}

thread_local! {
    static SLOTS: RefCell<SlotTable> = const { RefCell::new(SlotTable {
        active: Vec::new(),
        pending: Vec::new(),
        next_token: 1,
    }) };
}

/// A reserved, not-yet-committed runtime slot.
///
/// The guard owns exactly one pending reservation. Dropping it before
/// [`Self::commit_with`] releases that reservation; consuming it in
/// `commit_with` atomically makes the slot active on success.
pub(crate) struct RuntimeSlotGuard {
    runtime_id: String,
    canvas_id: String,
    pending_token: Option<u64>,
}

impl RuntimeSlotGuard {
    /// Runtime id covered by this reservation.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn runtime_id(&self) -> &str {
        &self.runtime_id
    }

    /// Canvas id covered by this reservation.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn canvas_id(&self) -> &str {
        &self.canvas_id
    }

    /// Commit the slot around the actual registry insertion.
    ///
    /// `register` is deliberately a closure: if it fails (or panics), the
    /// pending reservation has already been removed and the slot stays free.
    /// The active key is added only after `register` returns `Ok`.
    pub(crate) fn commit_with<F>(mut self, register: F) -> Result<(), String>
    where
        F: FnOnce() -> Result<(), String>,
    {
        let token = self
            .pending_token
            .take()
            .ok_or_else(|| "Y901: runtime 槽位事务已经提交或取消".to_string())?;
        if !remove_pending(token) {
            return Err("Y901: runtime 槽位预留丢失".to_string());
        }
        register()?;
        SLOTS.with(|slots| {
            slots.borrow_mut().active.push(SlotKey {
                runtime_id: self.runtime_id.clone(),
                canvas_id: self.canvas_id.clone(),
            });
        });
        Ok(())
    }
}

impl Drop for RuntimeSlotGuard {
    fn drop(&mut self) {
        if let Some(token) = self.pending_token.take() {
            remove_pending(token);
        }
    }
}

fn remove_pending(token: u64) -> bool {
    SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let Some(position) = slots
            .pending
            .iter()
            .position(|(pending, _)| *pending == token)
        else {
            return false;
        };
        slots.pending.remove(position);
        true
    })
}

/// Reserve a unique `(runtime_id, canvas_id)` pair before creating any DOM.
pub(crate) fn reserve(
    runtime_id: impl Into<String>,
    canvas_id: impl Into<String>,
) -> Result<RuntimeSlotGuard, String> {
    let key = SlotKey {
        runtime_id: runtime_id.into(),
        canvas_id: canvas_id.into(),
    };
    SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        if slots
            .active
            .iter()
            .any(|existing| existing.runtime_id == key.runtime_id)
        {
            return Err(format!("Y901: runtime id 已存在：{:?}", key.runtime_id));
        }
        if slots
            .active
            .iter()
            .any(|existing| existing.canvas_id == key.canvas_id)
        {
            return Err(format!("Y901: canvas 已挂载 runtime：{:?}", key.canvas_id));
        }
        if slots.pending.iter().any(|(_, existing)| {
            existing.runtime_id == key.runtime_id || existing.canvas_id == key.canvas_id
        }) {
            return Err(format!(
                "Y901: runtime 槽位正在被另一个安装事务占用：{:?} / {:?}",
                key.runtime_id, key.canvas_id
            ));
        }
        let token = slots.next_token;
        slots.next_token = slots.next_token.wrapping_add(1);
        slots.pending.push((token, key.clone()));
        Ok(RuntimeSlotGuard {
            runtime_id: key.runtime_id,
            canvas_id: key.canvas_id,
            pending_token: Some(token),
        })
    })
}

/// Release a committed slot when its runtime is disposed.
pub(crate) fn release_registered(runtime_id: &str, canvas_id: &str) {
    SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        if let Some(position) = slots.active.iter().position(|existing| {
            existing.runtime_id == runtime_id && existing.canvas_id == canvas_id
        }) {
            slots.active.remove(position);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clear() {
        SLOTS.with(|slots| {
            let mut slots = slots.borrow_mut();
            slots.active.clear();
            slots.pending.clear();
            slots.next_token = 1;
        });
    }

    #[test]
    fn reservation_blocks_duplicate_ids_and_canvas() {
        clear();
        let _guard = reserve("left", "canvas-left").expect("reserve");
        assert!(reserve("left", "canvas-other").is_err());
        assert!(reserve("other", "canvas-left").is_err());
        assert!(reserve("right", "canvas-right").is_ok());
    }

    #[test]
    fn dropping_a_guard_releases_the_pending_slot() {
        clear();
        {
            let _guard = reserve("left", "canvas-left").expect("reserve");
        }
        assert!(reserve("left", "canvas-left").is_ok());
    }

    #[test]
    fn registration_failure_releases_the_slot() {
        clear();
        let guard = reserve("left", "canvas-left").expect("reserve");
        let result = guard.commit_with(|| Err("injected register failure".to_string()));
        assert_eq!(result, Err("injected register failure".to_string()));
        assert!(
            reserve("left", "canvas-left").is_ok(),
            "注册失败不能泄漏预留槽位"
        );
    }

    #[test]
    fn successful_commit_stays_active_until_release() {
        clear();
        let guard = reserve("left", "canvas-left").expect("reserve");
        guard.commit_with(|| Ok(())).expect("commit");
        assert!(reserve("left", "canvas-left").is_err());
        release_registered("left", "canvas-left");
        assert!(reserve("left", "canvas-left").is_ok());
    }

    #[test]
    fn released_slot_can_be_reserved_and_committed_again() {
        clear();
        let guard = reserve("left", "canvas-left").expect("reserve");
        guard.commit_with(|| Ok(())).expect("commit");
        release_registered("left", "canvas-left");

        let guard = reserve("left", "canvas-left").expect("slot must be reusable");
        guard.commit_with(|| Ok(())).expect("second commit");

        assert!(
            reserve("left", "canvas-left").is_err(),
            "重新登记后槽位必须再次生效"
        );
        release_registered("left", "canvas-left");
    }
}
