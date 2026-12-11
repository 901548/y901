//! 一次性 UI 定时任务示例：启动、取消，以及任务到期后的应用命令。
//!
//! 运行：
//! ```text
//! cargo run --example ui_task -p y901-shell
//! ```
//!
//! `UiTask` 只保存命令和相对延迟，不保存闭包。任务到期后，
//! `Command::App` 会进入 `UiTree::drain_commands`，再由运行时交给
//! `Host::command`；因此定时任务和按钮、菜单走的是同一条业务命令路径。

use std::time::Duration;

use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::{Color, Command, Edges, Flex, FlexItem, Json, Timer, UiTask, UiTree};
use y901_widgets::{Button, TextLabel};

const START_COMMAND: &str = "timer.start";
const CANCEL_COMMAND: &str = "timer.cancel";
const DUE_COMMAND: &str = "timer.due";
const STATUS_ID: &str = "timer.status";
const DELAY: Duration = Duration::from_millis(1500);

/// 应用状态只保存取消句柄，不保存 UI 节点或业务闭包。
struct TimerHost {
    pending: Option<Timer>,
    fired: u32,
}

impl TimerHost {
    fn set_status(&self, tree: &mut UiTree, text: impl Into<String>) {
        if let Some(label) = tree.node_as_mut::<TextLabel>(STATUS_ID) {
            label.set_text(text);
        }
        tree.mark_layout_dirty(STATUS_ID);
        tree.invalidate(STATUS_ID);
    }
}

impl Host for TimerHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, tree: &mut UiTree, command: Command) -> bool {
        let Command::App { name, .. } = &command else {
            return false;
        };
        match name.as_str() {
            START_COMMAND => {
                if let Some(previous) = self.pending.take() {
                    let _ = tree.cancel_timer(&previous);
                }
                let timer = tree.schedule_task(UiTask::app_after(DELAY, DUE_COMMAND, Json::Null));
                self.pending = Some(timer);
                self.set_status(tree, "已启动：1.5 秒后触发一次性任务");
                true
            }
            CANCEL_COMMAND => {
                let Some(timer) = self.pending.take() else {
                    self.set_status(tree, "当前没有待触发的任务");
                    return true;
                };
                let removed = tree.cancel_timer(&timer);
                self.set_status(
                    tree,
                    if removed {
                        "已取消：待触发任务不会执行"
                    } else {
                        "任务已经触发，没有可取消的任务"
                    },
                );
                true
            }
            DUE_COMMAND => {
                self.pending = None;
                self.fired += 1;
                self.set_status(
                    tree,
                    format!("任务已触发（累计 {} 次）；可再次启动", self.fired),
                );
                true
            }
            _ => false,
        }
    }
}

fn build() -> UiTree {
    let buttons = Flex::row("timer.buttons")
        .gap(10.0)
        .flex_item(FlexItem::height(36.0))
        .push(Box::new(
            Button::new("timer.start-button", "启动 1.5 秒任务")
                .on_click(START_COMMAND, Json::obj()),
        ))
        .push(Box::new(
            Button::new("timer.cancel-button", "取消").on_click(CANCEL_COMMAND, Json::obj()),
        ));

    let root = Flex::column("root")
        .background(Color::from_rgb8(14, 14, 20))
        .padding(Edges::all(24.0))
        .gap(14.0)
        .push(Box::new(
            TextLabel::new("timer.title", "UiTask / Timer")
                .size(20.0)
                .color(Color::rgba(0.9, 0.94, 1.0, 1.0))
                .flex_item(FlexItem::height(30.0)),
        ))
        .push(Box::new(
            TextLabel::new(STATUS_ID, "就绪：启动后等待任务到期，或立即取消")
                .color(Color::rgba(0.72, 0.78, 0.9, 1.0))
                .flex_item(FlexItem::height(28.0)),
        ))
        .push(Box::new(buttons));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    create_runtime().run(
        Box::new(TimerHost {
            pending: None,
            fired: 0,
        }),
        Box::new(build),
        Options::new("Y901 · UiTask", 560, 240),
    )
}
