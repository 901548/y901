//! Native desktop debug probe example.
//!
//! The foreground thread owns the normal platform window.  A background thread
//! waits for one completed, presented frame, prints one stable JSON document,
//! and terminates the smoke process.  The example is intentionally gated by
//! `desktop-debug`; it is not part of the default application surface.
//!
//! Run on Windows:
//! ```text
//! cargo run -p y901-shell --example native_debug --features desktop-debug -- --stats --soft
//! cargo run -p y901-shell --example native_debug --features desktop-debug -- --tree
//! cargo run -p y901-shell --example native_debug --features desktop-debug -- --query "value~=redacted" --limit 8
//! ```

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
mod native_debug {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use y901_runtime::debug::{DebugProbe, DebugSnapshot};
    use y901_runtime::DEBUG_SNAPSHOT_SCHEMA_VERSION;
    use y901_runtime::{Host, Options};
    use y901_shell::create_runtime;
    use y901_ui::{
        Color, Command, Constraints, Edges, EventCtx, EventResult, Flex, FlexItem, Json, Query,
        Rect, RenderCtx, Semantics, Size, TextMetrics, UiEvent, UiTree, Widget,
    };
    use y901_widgets::TextLabel;

    const SENSITIVE_ID: &str = "sensitive-sentinel";
    const SENSITIVE_SENTINEL: &str = "Y901_NATIVE_DEBUG_SENTINEL_7f39";
    const DEFAULT_TIMEOUT_MS: u64 = 20_000;
    const MAX_TIMEOUT_MS: u64 = 86_400_000;
    const DEFAULT_QUERY_LIMIT: usize = 32;

    #[derive(Debug)]
    enum RequestMode {
        Snapshot,
        Tree,
        Query(String),
    }

    #[derive(Debug)]
    struct CliOptions {
        stats: bool,
        soft: bool,
        timeout: Duration,
        mode: RequestMode,
        limit: usize,
    }

    struct DebugHost {
        first_idle: bool,
        sentinel_action_sent: bool,
        popup_opened: bool,
    }

    impl DebugHost {
        fn new() -> Self {
            Self {
                first_idle: true,
                sentinel_action_sent: false,
                popup_opened: false,
            }
        }
    }

    impl Host for DebugHost {
        fn idle(&mut self, tree: &mut UiTree) {
            // A probe snapshot is taken after `render`; make sure the first
            // frame has work even if the platform would otherwise skip it.
            if self.first_idle {
                self.first_idle = false;
                tree.invalidate_all();
            }
            if !self.popup_opened {
                self.popup_opened = true;
                let popup = Flex::column("debug-popup")
                    .background(Color::from_rgb8(25, 28, 36))
                    .padding(Edges::all(8.0))
                    .push(Box::new(TextLabel::new(
                        "debug-popup-item",
                        "Native popup snapshot",
                    )));
                let _ = tree.open_popup(Box::new(popup), Rect::new(32.0, 32.0, 220.0, 56.0));
            }

            // Exercise the privacy contract: action args and semantic values
            // must not appear in the debug snapshot or action trace.
            if !self.sentinel_action_sent {
                self.sentinel_action_sent = true;
                let _ = tree.dispatch_to(
                    SENSITIVE_ID,
                    &UiEvent::Action {
                        name: "native_debug_privacy_probe".to_string(),
                        args: Json::obj().set("token", SENSITIVE_SENTINEL),
                    },
                );
            }
        }

        fn command(&mut self, _tree: &mut UiTree, _command: Command) -> bool {
            false
        }
    }

    struct SensitiveProbe {
        rect: Rect,
    }

    impl SensitiveProbe {
        fn new() -> Self {
            Self { rect: Rect::ZERO }
        }
    }

    impl Widget for SensitiveProbe {
        fn id(&self) -> &str {
            SENSITIVE_ID
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(2.0, 2.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if matches!(event, UiEvent::Action { .. }) {
                EventResult::Handled
            } else {
                EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            let mut semantics = Semantics::default();
            semantics.value = SENSITIVE_SENTINEL.to_string();
            semantics.description = SENSITIVE_SENTINEL.to_string();
            semantics.sensitive = true;
            semantics
        }
    }

    fn build_tree() -> UiTree {
        let root = Flex::column("root")
            .background(Color::from_rgb8(12, 12, 16))
            .padding(Edges::all(20.0))
            .push(Box::new(
                TextLabel::new("title", "Y901 native debug")
                    .size(18.0)
                    .color(Color::rgba(0.85, 0.9, 1.0, 1.0))
                    .flex_item(FlexItem::height(28.0)),
            ))
            .push(Box::new(SensitiveProbe::new()));
        UiTree::new(Box::new(root))
    }

    fn frame_presented(snapshot: &DebugSnapshot) -> bool {
        snapshot
            .json
            .get("frame")
            .and_then(|frame| frame.get("presented"))
            .and_then(Json::as_bool)
            .unwrap_or(false)
    }

    fn stats_available(snapshot: &DebugSnapshot) -> bool {
        snapshot
            .json
            .get("debug")
            .and_then(|debug| debug.get("statsAvailable"))
            .and_then(Json::as_bool)
            .unwrap_or(false)
    }

    fn wait_for_presented_snapshot(
        probe: &DebugProbe,
        require_stats: bool,
        timeout: Duration,
    ) -> Result<DebugSnapshot, String> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| "debug timeout 过大，超出可等待范围".to_string())?;
        let mut last_state = "no completed snapshot".to_string();

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "等待已呈现帧超时（require_stats={require_stats}，最后状态：{last_state}）"
                ));
            }

            let snapshot = probe
                .snapshot(remaining)
                .map_err(|error| format!("debug snapshot 失败：{error}"))?;
            if snapshot.schema_version != DEBUG_SNAPSHOT_SCHEMA_VERSION {
                return Err(format!(
                    "debug snapshot schemaVersion={}，期望 {DEBUG_SNAPSHOT_SCHEMA_VERSION}",
                    snapshot.schema_version,
                ));
            }
            if snapshot.backend.is_none() {
                return Err("debug snapshot 没有报告 backend（后端统计能力未接入？）".to_string());
            }

            let presented = frame_presented(&snapshot);
            let stats = stats_available(&snapshot);
            if presented && (!require_stats || stats) {
                return Ok(snapshot);
            }
            last_state = format!("presented={presented} statsAvailable={stats}");
        }
    }

    fn effective_query_limit(selector: &str, requested: usize) -> usize {
        Query::parse(selector)
            .ok()
            .map(|query| {
                query
                    .limit
                    .map_or(requested, |query_limit| query_limit.min(requested))
                    .min(y901_ui::tree::DEBUG_QUERY_MAX_LIMIT)
            })
            .unwrap_or(0)
    }

    fn collect_output(
        probe: &DebugProbe,
        snapshot: DebugSnapshot,
        mode: RequestMode,
        limit: usize,
        timeout: Duration,
    ) -> Result<Json, String> {
        let diagnostics = snapshot.json.get("tree").cloned().unwrap_or(Json::Null);
        let mut output = snapshot
            .json
            .set("generation", snapshot.generation)
            .set(
                "atlasPressureSchemaVersion",
                y901_render::atlas_pressure::ATLAS_PRESSURE_SCHEMA_VERSION,
            )
            .set(
                "atlasPressureLimits",
                y901_render::atlas_pressure::LIMITS.to_json(),
            );

        match mode {
            RequestMode::Snapshot => {
                output = output.set("mode", "snapshot");
            }
            RequestMode::Tree => {
                let tree = probe
                    .tree(timeout)
                    .map_err(|error| format!("debug tree 请求失败：{error}"))?;
                output = output
                    .set("mode", "tree")
                    .set("diagnostics", diagnostics)
                    .set("tree", tree);
            }
            RequestMode::Query(selector) => {
                let effective_limit = effective_query_limit(&selector, limit);
                let nodes = probe
                    .query(&selector, limit, timeout)
                    .map_err(|error| format!("debug query 请求失败：{error}"))?;
                let count = nodes.len() as u64;
                let nodes = Json::Arr(nodes.iter().map(|node| node.to_json()).collect());
                output = output.set("mode", "query").set(
                    "query",
                    Json::obj()
                        .set("limit", effective_limit as u64)
                        .set("limitRequested", limit as u64)
                        .set("limitEffective", effective_limit as u64)
                        .set("count", count)
                        .set("nodes", nodes),
                );
            }
        }
        Ok(output)
    }

    fn output_and_exit(json: Json) {
        let line = json.dump();

        let mut stdout = std::io::stdout().lock();
        if writeln!(stdout, "{line}").is_err() || stdout.flush().is_err() {
            eprintln!("[native_debug] 无法写入 stdout");
            std::process::exit(1);
        }
        // The foreground thread is blocked in the platform event loop.  This
        // example is a one-shot diagnostic process, so a clean process exit is
        // the deterministic way to end the smoke run.
        std::process::exit(0);
    }

    fn parse_args(args: &[String]) -> Result<CliOptions, String> {
        let mut stats = false;
        let mut soft = false;
        let mut timeout_ms = DEFAULT_TIMEOUT_MS;
        let mut mode = RequestMode::Snapshot;
        let mut limit = DEFAULT_QUERY_LIMIT;
        let mut limit_set = false;
        let mut index = 0;

        while index < args.len() {
            match args[index].as_str() {
                "--stats" => stats = true,
                "--no-stats" => stats = false,
                "--soft" | "--force-soft" => soft = true,
                "--tree" => {
                    if !matches!(mode, RequestMode::Snapshot) {
                        return Err("--tree 与 --query 只能选择一个".to_string());
                    }
                    mode = RequestMode::Tree;
                }
                "--query" => {
                    if !matches!(mode, RequestMode::Snapshot) {
                        return Err("--tree 与 --query 只能选择一个".to_string());
                    }
                    index += 1;
                    let selector = args
                        .get(index)
                        .ok_or_else(|| "--query 缺少选择器表达式".to_string())?;
                    mode = RequestMode::Query(selector.clone());
                }
                "--limit" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--limit 缺少非负整数".to_string())?;
                    limit = value
                        .parse::<usize>()
                        .map_err(|_| format!("--limit 不是非负整数：{value}"))?;
                    limit_set = true;
                }
                "--timeout-ms" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--timeout-ms 缺少毫秒值".to_string())?;
                    timeout_ms = value
                        .parse::<u64>()
                        .map_err(|_| format!("--timeout-ms 不是整数：{value}"))?;
                    if timeout_ms == 0 {
                        return Err("--timeout-ms 必须大于 0".to_string());
                    }
                    if timeout_ms > MAX_TIMEOUT_MS {
                        return Err(format!(
                            "--timeout-ms 过大（最大 {MAX_TIMEOUT_MS}，约 24 小时）"
                        ));
                    }
                }
                other => return Err(format!("未知参数：{other}")),
            }
            index += 1;
        }

        if limit_set && !matches!(mode, RequestMode::Query(_)) {
            return Err("--limit 只能与 --query 一起使用".to_string());
        }
        Ok(CliOptions {
            stats,
            soft,
            timeout: Duration::from_millis(timeout_ms),
            mode,
            limit,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn oversized_cli_timeout_is_rejected() {
            let args = vec!["--timeout-ms".to_string(), u64::MAX.to_string()];
            let error = parse_args(&args).expect_err("超大 timeout 必须被拒绝");
            assert!(error.contains("过大"), "{error}");
        }

        #[test]
        fn effective_query_limit_tracks_selector_and_hard_cap() {
            assert_eq!(effective_query_limit("", 32), 32);
            assert_eq!(effective_query_limit("limit=2", 32), 2);
            assert_eq!(effective_query_limit("limit=0", 8), 0);
            assert_eq!(
                effective_query_limit("", usize::MAX),
                y901_ui::tree::DEBUG_QUERY_MAX_LIMIT
            );
        }
    }

    pub fn run() -> Result<(), String> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let cli = parse_args(&args)?;
        if cli.soft {
            std::env::set_var("Y901_FORCE_SOFT", "1");
        }

        let probe = DebugProbe::new();
        if cli.stats {
            probe.set_frame_stats_enabled(true);
        }
        // Keep the privacy guard meaningful in the generated JSON.
        probe.set_action_trace_enabled(true);

        let background_probe = probe.clone();
        let stats = cli.stats;
        let timeout = cli.timeout;
        let mode = cli.mode;
        let limit = cli.limit;
        std::thread::Builder::new()
            .name("y901-debug-snapshot".to_string())
            .spawn(
                move || match wait_for_presented_snapshot(&background_probe, stats, timeout) {
                    Ok(snapshot) => {
                        match collect_output(&background_probe, snapshot, mode, limit, timeout) {
                            Ok(json) => output_and_exit(json),
                            Err(error) => {
                                eprintln!("[native_debug] {error}");
                                std::process::exit(1);
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("[native_debug] {error}");
                        std::process::exit(1);
                    }
                },
            )
            .map_err(|error| format!("启动 snapshot 线程失败：{error}"))?;

        let title = format!("Y901 Native Debug {}", std::process::id());
        let options = Options::new(title, 640, 320).debug_probe(probe);
        create_runtime().run(Box::new(DebugHost::new()), Box::new(build_tree), options)
    }
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
fn main() -> Result<(), String> {
    native_debug::run()
}
