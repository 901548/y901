//! **端到端示例应用**（组合态验收靶子）。
//!
//! ```text
//! cargo run -p y901-shell --features a11y --example app_demo
//! ```
//!
//! 界面定义在 [`y901_shell::app_demo::build`]，与
//! `tests/app_demo_smoke.rs` **共用同一份** —— 示例里能跑的东西，测试里也跑得到。

fn main() -> Result<(), String> {
    #[cfg(all(feature = "a11y", target_os = "windows"))]
    eprintln!("[app_demo] Windows UIA 桥已启用：可用「讲述人」(Win+Ctrl+Enter) 验收");

    y901_shell::create_runtime().run(
        Box::new(y901_shell::app_demo::Host::default()),
        Box::new(y901_shell::app_demo::build),
        y901_shell::app_demo::options(),
    )
}
