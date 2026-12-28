//! 原生 Wayland 的 `PlatformRuntime` 接线。
//!
//! 与 X11 后端共享 `y901-runtime` 的帧循环、会话协调器和 `SoftBackend`；
//! 本文件只负责窗口创建顺序、`Host`/`Waker` 注入与每窗口线程生命周期。

use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};

use y901_runtime::session::{
    run_with_spawner, run_with_spawner_try, SessionHandle, SessionSpawner, SessionWindowFactory,
    TrySessionWindowFactory, WindowControlReceiver,
};
use y901_runtime::window::WindowBackend;
use y901_runtime::{Host, Options, PlatformRuntime, TryWindowFactory, WindowFactory};
use y901_ui::{PopupHosting, Size, UiTree};

use crate::window::WaylandWindow;

/// Wayland 平台入口。
pub struct WaylandRuntime;

/// 串行化窗口工厂调用，保持 `make(i)` 的确定性顺序。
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

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "非字符串 panic payload".to_string()
    }
}

fn catch_window_thread<T>(run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(result) => result,
        Err(payload) => Err(format!(
            "窗口线程 panic：{}",
            panic_payload_message(payload.as_ref())
        )),
    }
}

type SessionExitCallback = Box<dyn FnOnce(Result<(), String>) + Send>;

struct SessionExitGuard {
    on_exit: Option<SessionExitCallback>,
}

impl SessionExitGuard {
    fn new(on_exit: SessionExitCallback) -> Self {
        Self {
            on_exit: Some(on_exit),
        }
    }

    fn finish(&mut self, result: Result<(), String>) {
        if let Some(on_exit) = self.on_exit.take() {
            on_exit(result);
        }
    }
}

impl Drop for SessionExitGuard {
    fn drop(&mut self) {
        self.finish(Err("窗口线程 panic".to_string()));
    }
}

fn apply_ui_options(tree: &mut UiTree, options: &Options) {
    if options.native_popups_enabled() {
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    }
}

fn run_session_window(
    id: y901_runtime::session::WindowId,
    options: Options,
    session: SessionHandle,
    make: Arc<Mutex<TrySessionWindowFactory>>,
    mut control: WindowControlReceiver,
) -> Result<(), String> {
    let mut window = WaylandWindow::create(&options)?;
    let caps = window.capabilities();
    eprintln!(
        "[y901] Wayland 能力：compositor=v{} xdg_wm_base=v{} seat={} pointer={} keyboard={} viewporter={} fractional_scale={} presentation={} text_input={} data_device={}",
        caps.compositor_version,
        caps.xdg_wm_base_version,
        caps.seat,
        caps.pointer,
        caps.keyboard,
        caps.viewporter,
        caps.fractional_scale,
        caps.presentation,
        caps.text_input,
        caps.data_device,
    );
    eprintln!(
        "[y901] Wayland 状态：pointer_focus={} keyboard_focus={} maximized={} keymap_bytes={} clipboard_mimes={} frames={} configure_acks={}",
        caps.pointer_focused,
        caps.keyboard_focused,
        caps.maximized,
        caps.keymap_bytes,
        caps.clipboard_mime_types,
        caps.frames_acknowledged,
        caps.configure_acks,
    );
    let (mut host, mut tree) = {
        let mut guard = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard(id, options.clone(), session)?
    };
    let waker = window.waker();
    host.attach_waker(Arc::clone(&waker));
    control.set_waker(waker);

    apply_ui_options(&mut tree, &options);
    let (width, height) = window.viewport();
    tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
    y901_runtime::runtime::run_loop_with_session(
        &mut window,
        &mut tree,
        host.as_mut(),
        &mut control,
    )
}

impl SessionSpawner for WaylandRuntime {
    fn spawn_session_window(
        &mut self,
        id: y901_runtime::session::WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<SessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
        let make: Arc<Mutex<TrySessionWindowFactory>> =
            Arc::new(Mutex::new(Box::new(move |id, options, session| {
                let mut guard = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                Ok(guard(id, options, session))
            })));
        self.spawn_session_window_try(id, options, session, make, control, on_exit)
    }

    fn spawn_session_window_try(
        &mut self,
        id: y901_runtime::session::WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<TrySessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
        std::thread::Builder::new()
            .name(format!("y901-wayland-session-{}", id.get()))
            .spawn(move || {
                let mut exit = SessionExitGuard::new(on_exit);
                let result =
                    catch_window_thread(|| run_session_window(id, options, session, make, control));
                exit.finish(result.clone());
                result
            })
            .map_err(|error| format!("启动 Wayland 窗口线程失败：{error}"))
    }
}

impl PlatformRuntime for WaylandRuntime {
    fn run(
        &mut self,
        mut host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
        options: Options,
    ) -> Result<(), String> {
        let mut window = WaylandWindow::create(&options)?;
        host.attach_waker(window.waker());

        let mut tree = build();
        apply_ui_options(&mut tree, &options);
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        y901_runtime::runtime::run_loop(&mut window, &mut tree, host.as_mut())
    }

    fn run_many(&mut self, options_list: Vec<Options>, make: WindowFactory) -> Result<(), String> {
        let make = Arc::new(Mutex::new(make));
        let make: TryWindowFactory = Box::new(move |index| {
            let mut guard = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            Ok(guard(index))
        });
        self.try_run_many(options_list, make)
    }

    fn try_run_many(
        &mut self,
        options_list: Vec<Options>,
        make: TryWindowFactory,
    ) -> Result<(), String> {
        let make = Arc::new(Mutex::new(make));
        let factory_order = FactoryOrder::new();
        let handles: Vec<(usize, std::thread::JoinHandle<Result<(), String>>)> = options_list
            .into_iter()
            .enumerate()
            .map(|(index, options)| {
                let make = Arc::clone(&make);
                let order = Arc::clone(&factory_order);
                let handle = std::thread::spawn(move || {
                    catch_window_thread(|| -> Result<(), String> {
                        let ticket = order.ticket(index);
                        let turn = ticket.wait_for_turn();
                        let (host, tree) = {
                            let mut guard =
                                make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            guard(index)?
                        };
                        drop(turn);
                        let mut runtime = WaylandRuntime;
                        runtime.run(host, Box::new(move || tree), options)
                    })
                });
                (index, handle)
            })
            .collect();

        let mut errors = Vec::new();
        for (index, handle) in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => errors.push(format!("窗口 {index}: {error}")),
                Err(payload) => errors.push(format!(
                    "窗口 {index}: 建窗线程 panic：{}",
                    panic_payload_message(payload.as_ref())
                )),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn run_session(
        &mut self,
        initial: Vec<Options>,
        make: SessionWindowFactory,
    ) -> Result<(), String> {
        run_with_spawner(self, initial, make)
    }

    fn run_session_with_handle(
        &mut self,
        initial: Vec<Options>,
        make: SessionWindowFactory,
        on_ready: Box<dyn FnOnce(SessionHandle)>,
    ) -> Result<(), String> {
        y901_runtime::run_session_with_handle_spawner(self, initial, make, on_ready)
    }

    fn try_run_session(
        &mut self,
        initial: Vec<Options>,
        make: TrySessionWindowFactory,
    ) -> Result<(), String> {
        run_with_spawner_try(self, initial, make)
    }

    fn try_run_session_with_handle(
        &mut self,
        initial: Vec<Options>,
        make: TrySessionWindowFactory,
        on_ready: Box<dyn FnOnce(SessionHandle)>,
    ) -> Result<(), String> {
        y901_runtime::run_session_with_handle_spawner_try(self, initial, make, on_ready)
    }
}

#[cfg(test)]
mod options_tests {
    use super::apply_ui_options;
    use y901_runtime::Options;
    use y901_ui::{Flex, PopupHosting, UiTree};

    #[test]
    fn native_popup_option_is_applied_to_the_runtime_tree() {
        let mut tree = UiTree::new(Box::new(Flex::column("options-root")));

        apply_ui_options(&mut tree, &Options::new("default", 320, 200));
        assert_eq!(
            tree.popup_hosting(),
            PopupHosting::InWindow,
            "默认必须保持窗口内浮层"
        );

        apply_ui_options(
            &mut tree,
            &Options::new("native", 320, 200).native_popups(true),
        );
        assert_eq!(
            tree.popup_hosting(),
            PopupHosting::NativeWhenClipped,
            "Wayland Runtime 入口必须真正启用 xdg_popup 原生弹层选项"
        );
    }
}
