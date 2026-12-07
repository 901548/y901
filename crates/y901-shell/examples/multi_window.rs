//! 应用会话多窗口示例：启动三个窗口，并在运行期新建/关闭窗口。
//!
//! 验证的事：
//! - `PlatformRuntime::run_session` 的工厂收到稳定 `WindowId`、窗口参数与会话句柄；
//! - 各窗口通过共享注册表找到偏好窗口/检查器，并请求聚焦；
//! - `Host::event` 先消费会话快捷键，返回 `Handled` 后事件不再下发给 `UiTree`；
//! - 关闭中间窗口只结束该窗口，其他窗口继续运行。
//!
//! 运行：
//! ```bash
//! cargo run -p y901-shell --example multi_window
//! cargo run -p y901-shell --example multi_window -- --force-soft
//! ```
//!
//! Desktop-only: the WASM runtime is explicitly single-page/single-canvas and
//! does not provide a browser multi-window contract. The wasm build keeps an
//! explicit stub so `--all-targets` checks the target without implying that this
//! example can run in a browser.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};

#[cfg(not(target_arch = "wasm32"))]
use y901_runtime::{Host, Options};
#[cfg(not(target_arch = "wasm32"))]
use y901_shell::{create_runtime, SessionHandle, WindowId};
#[cfg(not(target_arch = "wasm32"))]
use y901_ui::{Color, Command, Edges, EventResult, Flex, FlexItem, Key, UiEvent, UiTree};
#[cfg(not(target_arch = "wasm32"))]
use y901_widgets::TextLabel;

#[cfg(not(target_arch = "wasm32"))]
const MAIN_TITLE: &str = "Y901 主窗口";
#[cfg(not(target_arch = "wasm32"))]
const PREFERENCES_TITLE: &str = "Y901 偏好窗口";
#[cfg(not(target_arch = "wasm32"))]
const INSPECTOR_TITLE: &str = "Y901 检查器";
#[cfg(not(target_arch = "wasm32"))]
const DYNAMIC_TITLE_PREFIX: &str = "Y901 动态窗口";

#[cfg(not(target_arch = "wasm32"))]
const SHORTCUTS: [&str; 5] = [
    "Ctrl+N  运行期新建窗口",
    "Ctrl+W  关闭当前窗口",
    "Ctrl+Q  退出整个会话",
    "F1      聚焦偏好窗口",
    "F2      聚焦检查器",
];

/// 窗口在应用语义中的角色；用于共享注册表定位聚焦目标。
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowRole {
    Main,
    Preferences,
    Inspector,
    Dynamic,
}

#[cfg(not(target_arch = "wasm32"))]
impl WindowRole {
    fn from_title(title: &str) -> Self {
        match title {
            MAIN_TITLE => Self::Main,
            PREFERENCES_TITLE => Self::Preferences,
            INSPECTOR_TITLE => Self::Inspector,
            _ => Self::Dynamic,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Main => "主窗口",
            Self::Preferences => "偏好窗口",
            Self::Inspector => "检查器",
            Self::Dynamic => "动态窗口",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Main => "主窗口发起会话级操作；关闭它不会影响仍存活的其他窗口。",
            Self::Preferences => "偏好窗口位于初始窗口中间；关闭它不影响主窗口和检查器。",
            Self::Inspector => "检查器由主窗口的 F2 聚焦，也可独立关闭。",
            Self::Dynamic => "该窗口由 Ctrl+N 在运行期创建，拥有自己的稳定 WindowId。",
        }
    }
}

/// 所有窗口共享的窗口注册表。
///
/// 注册表只保存应用语义需要的稳定 id，不保存平台句柄。
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct WindowRegistry {
    main: Option<WindowId>,
    preferences: Option<WindowId>,
    inspector: Option<WindowId>,
    next_dynamic: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl WindowRegistry {
    fn register(&mut self, id: WindowId, role: WindowRole) {
        match role {
            WindowRole::Main => self.main = Some(id),
            WindowRole::Preferences => self.preferences = Some(id),
            WindowRole::Inspector => self.inspector = Some(id),
            WindowRole::Dynamic => {}
        }
    }

    fn unregister(&mut self, id: WindowId) {
        for slot in [&mut self.main, &mut self.preferences, &mut self.inspector] {
            if *slot == Some(id) {
                *slot = None;
            }
        }
    }

    fn target(&self, role: WindowRole) -> Option<WindowId> {
        match role {
            WindowRole::Main => self.main,
            WindowRole::Preferences => self.preferences,
            WindowRole::Inspector => self.inspector,
            WindowRole::Dynamic => None,
        }
    }

    fn next_dynamic_title(&mut self) -> String {
        self.next_dynamic += 1;
        format!("{DYNAMIC_TITLE_PREFIX} {}", self.next_dynamic)
    }
}

/// 每个窗口一个 Host：保存自己的 id、会话句柄与共享注册表。
#[cfg(not(target_arch = "wasm32"))]
struct WindowHost {
    id: WindowId,
    session: SessionHandle,
    windows: Arc<Mutex<WindowRegistry>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl WindowHost {
    fn registry(&self) -> std::sync::MutexGuard<'_, WindowRegistry> {
        self.windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn open_dynamic_window(&self) {
        let options = {
            let mut registry = self.registry();
            Options::new(registry.next_dynamic_title(), 520, 320)
        };
        if let Err(error) = self.session.open(options) {
            eprintln!("窗口 {} 新建失败：{error}", self.id);
        }
    }

    fn close_current_window(&self) {
        self.registry().unregister(self.id);
        if let Err(error) = self.session.close(self.id) {
            eprintln!("窗口 {} 关闭失败：{error}", self.id);
        }
    }

    fn focus_window(&self, role: WindowRole) {
        let target = self.registry().target(role);
        if let Some(id) = target {
            if let Err(error) = self.session.focus(id) {
                eprintln!("聚焦窗口 {} 失败：{error}", id);
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Host for WindowHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }

    fn event(&mut self, _tree: &mut UiTree, event: &UiEvent) -> EventResult {
        let UiEvent::Key { key, modifiers } = event else {
            return EventResult::Ignored;
        };
        match key {
            Key::Char('n') | Key::Char('N') if modifiers.ctrl => {
                self.open_dynamic_window();
                EventResult::Handled
            }
            Key::Char('w') | Key::Char('W') if modifiers.ctrl => {
                self.close_current_window();
                EventResult::Handled
            }
            Key::Char('q') | Key::Char('Q') if modifiers.ctrl => {
                if let Err(error) = self.session.quit() {
                    eprintln!("窗口 {} 退出失败：{error}", self.id);
                }
                EventResult::Handled
            }
            Key::Function(1) => {
                self.focus_window(WindowRole::Preferences);
                EventResult::Handled
            }
            Key::Function(2) => {
                self.focus_window(WindowRole::Inspector);
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        self.registry().unregister(self.id);
        true
    }
}

/// 每个窗口各自的界面树；标题与正文都显示稳定 id 和快捷键说明。
#[cfg(not(target_arch = "wasm32"))]
fn build_window(id: WindowId, role: WindowRole, window_title: &str) -> UiTree {
    let fg = Color::rgba(0.86, 0.91, 1.0, 1.0);
    let muted = Color::rgba(0.62, 0.68, 0.78, 1.0);
    let accent = Color::rgba(0.55, 0.76, 1.0, 1.0);

    let mut root = Flex::column("root")
        .gap(10.0)
        .background(Color::from_rgb8(12, 12, 16))
        .padding(Edges::all(24.0))
        .push(Box::new(
            TextLabel::new("title", format!("{} · {id}", role.label()))
                .size(20.0)
                .color(fg)
                .flex_item(FlexItem::height(30.0)),
        ))
        .push(Box::new(
            TextLabel::new("window-title", format!("窗口标题：{window_title}"))
                .color(accent)
                .flex_item(FlexItem::height(22.0)),
        ))
        .push(Box::new(
            TextLabel::new("role", role.description())
                .color(muted)
                .flex_item(FlexItem::height(22.0)),
        ))
        .push(Box::new(
            TextLabel::new("shortcut-heading", "会话快捷键")
                .color(fg)
                .flex_item(FlexItem::height(28.0)),
        ));

    for (index, shortcut) in SHORTCUTS.iter().enumerate() {
        root = root.push(Box::new(
            TextLabel::new(format!("shortcut-{index}"), *shortcut)
                .color(muted)
                .flex_item(FlexItem::height(22.0)),
        ));
    }

    root = root.push(Box::new(
        TextLabel::new(
            "close-note",
            "可先关闭偏好窗口，再验证主窗口与检查器仍可继续新建/关闭窗口。",
        )
        .color(accent)
        .flex_item(FlexItem::height(22.0)),
    ));

    UiTree::new(Box::new(root))
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--force-soft") {
        std::env::set_var("Y901_FORCE_SOFT", "1");
    }

    let initial_options = vec![
        Options::new(MAIN_TITLE, 760, 520),
        Options::new(PREFERENCES_TITLE, 440, 320),
        Options::new(INSPECTOR_TITLE, 480, 360),
    ];
    let windows = Arc::new(Mutex::new(WindowRegistry::default()));

    // `Host` / `UiTree` 不是 `Send`，工厂必须在各自窗口线程内运行。
    let make: y901_runtime::session::SessionWindowFactory = Box::new(
        move |id: WindowId, options: Options, session: SessionHandle| {
            let role = WindowRole::from_title(options.title());
            windows
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .register(id, role);
            let tree = build_window(id, role, options.title());
            let host = WindowHost {
                id,
                session,
                windows: Arc::clone(&windows),
            };
            (Box::new(host) as Box<dyn Host>, tree)
        },
    );

    create_runtime().run_session(initial_options, make)
}

#[cfg(target_arch = "wasm32")]
fn main() {
    // Intentionally empty: see the desktop-only note above.
}
