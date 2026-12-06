//! Win32 平台运行时。
//!
//! 平台特有的部分（窗口创建、D3D/GDI 提交、IME、光标、快照）都在 [`Window`] 里；
//! 事件循环本身与 X11 共用 `y901-runtime::runtime::run_loop`。

use y901_runtime::{Host, Options, PlatformRuntime};
use y901_ui::{PopupHosting, UiTree};

use crate::window::Window;

use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};

#[cfg(feature = "desktop-debug")]
fn mark_debug_ui_thread(
    options: &Options,
) -> Result<Option<y901_runtime::debug::DebugStartupGuard>, String> {
    options
        .debug_probe_ref()
        .map(|probe| {
            probe
                .mark_ui_thread()
                .map_err(|error| format!("desktop-debug: {error}"))
        })
        .transpose()
}

/// Win32 平台运行时。
pub struct Win32Runtime;

/// 串行化并排序窗口工厂调用。
///
/// 窗口本身必须在线程内创建（`Host`/`UiTree` 都不是 `Send`），但 `make(i)` 的
/// 调用顺序不能由线程调度决定：Host 初始化、初始命令目标等都可能依赖窗口索引。
/// 帧循环仍并行；这里只让工厂按 `0,1,2,…` 的次序进入临界区。
#[derive(Default)]
struct FactoryOrder {
    state: Mutex<FactoryOrderState>,
    ready: Condvar,
}

#[derive(Default)]
struct FactoryOrderState {
    next: usize,
    skipped: BTreeSet<usize>,
}

struct FactoryTicket {
    order: Arc<FactoryOrder>,
    index: usize,
    skip_on_drop: bool,
}

struct FactoryTurn {
    order: Arc<FactoryOrder>,
    index: usize,
}

impl FactoryOrder {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn ticket(self: &Arc<Self>, index: usize) -> FactoryTicket {
        FactoryTicket {
            order: Arc::clone(self),
            index,
            skip_on_drop: true,
        }
    }

    fn acquire(&self, index: usize) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.next != index {
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn skip(&self, index: usize) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if index >= state.next {
            state.skipped.insert(index);
            advance_past_skipped(&mut state);
        }
        drop(state);
        self.ready.notify_all();
    }

    fn complete(&self, index: usize) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.next == index {
            state.next += 1;
            advance_past_skipped(&mut state);
        }
        drop(state);
        self.ready.notify_all();
    }
}

fn advance_past_skipped(state: &mut FactoryOrderState) {
    while state.skipped.remove(&state.next) {
        state.next += 1;
    }
}

impl FactoryTicket {
    fn wait_for_turn(mut self) -> FactoryTurn {
        self.skip_on_drop = false;
        self.order.acquire(self.index);
        FactoryTurn {
            order: Arc::clone(&self.order),
            index: self.index,
        }
    }
}

impl Drop for FactoryTicket {
    fn drop(&mut self) {
        if self.skip_on_drop {
            self.order.skip(self.index);
        }
    }
}

impl Drop for FactoryTurn {
    fn drop(&mut self) {
        self.order.complete(self.index);
    }
}

/// 走普通事件循环；仅当本窗口绑定了 `desktop-debug` probe 时走调试入口。
fn run_window_loop(
    window: &mut Window,
    tree: &mut UiTree,
    host: &mut dyn Host,
    options: &Options,
) -> Result<(), String> {
    #[cfg(feature = "desktop-debug")]
    if let Some(probe) = options.debug_probe_ref() {
        return y901_runtime::runtime::run_loop_with_debug(window, tree, host, probe);
    }
    #[cfg(not(feature = "desktop-debug"))]
    let _ = options;
    y901_runtime::runtime::run_loop(window, tree, host)
}

impl PlatformRuntime for Win32Runtime {
    fn run(
        &mut self,
        mut host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
        options: Options,
    ) -> Result<(), String> {
        // 启动期守卫必须一直持有到 Window::create / build() / attach 成功。
        // 失败或 panic 时由它 detach + notify，避免 probe 半绑定。
        #[cfg(feature = "desktop-debug")]
        let _debug_startup = mark_debug_ui_thread(&options)?;
        let mut window = Window::create(&options)?;

        // 把窗口的唤醒句柄交给 Host（`WindowWaker` 已提到模块级）。
        host.attach_waker(std::sync::Arc::new(WindowWaker(window.wake_handle())));

        let mut tree = build();
        if options.native_popups_enabled() {
            tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        }

        // 首帧前的初始布局（按客户区尺寸）。
        window.resize(&mut tree);

        // 主循环：事件 → 命令 → idle → 重排 → 主题 → 平台收尾 → 渲染 → 快照 → 统计。
        run_window_loop(&mut window, &mut tree, host.as_mut(), &options)?;
        Ok(())
    }

    /// 每窗口一线程。
    ///
    /// 为何并行可行：Win32 的消息队列**天生按线程隔离**（`GetMessage` 只取本线程消息），
    /// 所以每个线程跑自己的 `run_loop` 不需要任何分发器。
    ///
    /// `Window` / `Host` / `UiTree` **都在线程内创建** —— 它们都不是 `Send`，
    /// 不能跨线程传递（D3D11 设备有线程亲和性）。窗口创建与帧循环并行，但
    /// `make(i)` 按索引串行调用，因此 Host 初始化不依赖线程调度先后。
    fn run_many(
        &mut self,
        options_list: Vec<Options>,
        make: y901_runtime::WindowFactory,
    ) -> Result<(), String> {
        // `FnMut` 不能直接被多个线程共享，用 `Arc<Mutex<>>` 包一层。
        let make = std::sync::Arc::new(std::sync::Mutex::new(make));
        let factory_order = FactoryOrder::new();
        let handles: Vec<(usize, std::thread::JoinHandle<Result<(), String>>)> = options_list
            .into_iter()
            .enumerate()
            .map(|(i, options)| {
                let make = std::sync::Arc::clone(&make);
                let order = Arc::clone(&factory_order);
                // 带上窗口序号，供 join 时拼错误信息
                let handle = std::thread::spawn(move || -> Result<(), String> {
                    // 建窗失败时 ticket 在 drop 中标记该索引已跳过，避免后续窗口
                    // 永远等待一个不会进入工厂的序号。
                    let ticket = order.ticket(i);
                    #[cfg(feature = "desktop-debug")]
                    let _debug_startup = mark_debug_ui_thread(&options)?;
                    let mut window = Window::create(&options)?;
                    let turn = ticket.wait_for_turn();
                    let (mut host, mut tree) = {
                        let mut guard = make.lock().unwrap_or_else(|e| e.into_inner());
                        guard(i)
                    };
                    host.attach_waker(std::sync::Arc::new(WindowWaker(window.wake_handle())));
                    if options.native_popups_enabled() {
                        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
                    }
                    window.resize(&mut tree);
                    // 工厂、waker、选项与首帧布局都按窗口索引完成后再并行跑帧循环。
                    drop(turn);
                    run_window_loop(&mut window, &mut tree, host.as_mut(), &options)?;
                    Ok(())
                });
                (i, handle)
            })
            .collect();

        // 错误带窗口序号：多窗口下"哪个窗口失败"是必要信息。
        let mut errors = Vec::new();
        for (i, h) in handles {
            match h.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => errors.push(format!("窗口 {i}: {e}")),
                Err(_) => errors.push(format!("窗口 {i}: 建窗线程 panic")),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

/// 把 `WakeHandle` 适配成 `y901_runtime::Waker`（供 Host 打断 `wait_message`）。
///
/// 提到模块级：`run` 与 `run_many` 都要用（后者在线程内构造它）。
struct WindowWaker(crate::window::WakeHandle);

impl y901_runtime::Waker for WindowWaker {
    fn wake(&self) {
        self.0.wake();
    }
}

#[cfg(test)]
mod factory_order_tests {
    use super::FactoryOrder;
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    #[test]
    fn factory_turns_follow_window_index_order() {
        let order = FactoryOrder::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::new();

        for (delay_ms, index) in [(40_u64, 2_usize), (20, 1), (0, 0)] {
            let order = Arc::clone(&order);
            let log = Arc::clone(&log);
            handles.push(std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(delay_ms));
                let ticket = order.ticket(index);
                let turn = ticket.wait_for_turn();
                log.lock().unwrap().push(index);
                std::thread::sleep(Duration::from_millis(5));
                drop(turn);
            }));
        }

        for handle in handles {
            handle.join().expect("factory order worker");
        }
        assert_eq!(
            *log.lock().unwrap(),
            vec![0_usize, 1, 2],
            "线程就绪顺序不得改变 Host 工厂调用顺序"
        );
    }

    #[test]
    fn skipped_window_does_not_block_later_factories() {
        let order = FactoryOrder::new();
        drop(order.ticket(0));

        let (tx, rx) = mpsc::channel();
        let worker = Arc::clone(&order);
        let handle = std::thread::spawn(move || {
            let ticket = worker.ticket(1);
            let turn = ticket.wait_for_turn();
            tx.send(()).expect("notify main");
            drop(turn);
        });

        rx.recv_timeout(Duration::from_secs(1))
            .expect("跳过窗口 0 后，窗口 1 的工厂必须立即获得执行权");
        handle.join().expect("factory order worker");
    }
}
