# 下游冒烟：把“已发布到 crates.io 的 y901”当成真实用户来编译。
#
# 为什么需要它：仓库内测试用的是 path 依赖，本地全绿不代表发布版可用。
# 历史上就出现过“workspace 能编、已发布 crate 的 prelude 引用不存在路径”的问题；
# 只有从 registry 拉包才能复现。
#
# 用法：
#   powershell -NoProfile -File scripts/check-consumer.ps1                 # 测 crates.io 最新已发布版
#   powershell -NoProfile -File scripts/check-consumer.ps1 -Version 0.2.5  # 指定版本
#   powershell -NoProfile -File scripts/check-consumer.ps1 -Offline        # 用本地 cargo 缓存
#   powershell -NoProfile -File scripts/check-consumer.ps1 -PathRoot <worktree>
#                                                                          # 测未发布工作树（path 依赖）
#
# 矩阵：
#   - prelude + create_runtime；
#   - 真实产品组件（Table / CommandPalette / DatePicker / ToastQueue）；
#   - shaping / a11y / terminal 三个可选 feature 各自单独编译；
#   - PathRoot 模式额外覆盖 0.14 的 StatusBar / Accordion / Timer / 窗口属性 / 会话事件。
param(
    [string]$Version = '',
    [switch]$Offline,
    [string]$WorkDir = '',
    [string]$PathRoot = ''
)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
$ua = 'y901-consumer-smoke (github.com/901548/y901)'

function Fail([string]$msg) {
    Write-Host "[consumer] FAIL: $msg"
    exit 1
}

function Write-Utf8NoBom([string]$path, [string]$text) {
    [System.IO.File]::WriteAllText($path, $text, [System.Text.UTF8Encoding]::new($false))
}

$local = -not [string]::IsNullOrWhiteSpace($PathRoot)
if ($local) {
    $PathRoot = [System.IO.Path]::GetFullPath($PathRoot)
    $facadeManifest = Join-Path $PathRoot (Join-Path 'crates' (Join-Path 'y901' 'Cargo.toml'))
    if (-not (Test-Path -LiteralPath $facadeManifest -PathType Leaf)) {
        Fail "PathRoot 不是 Y901 仓库根目录（缺少 crates/y901/Cargo.toml）：$PathRoot"
    }
    if ($Version) {
        Write-Host "[consumer] PathRoot 模式忽略 -Version $Version"
    }
    Write-Host "[consumer] 目标：$PathRoot（path 依赖，未发布工作树）"
}
elseif (-not $Version) {
    try {
        $resp = Invoke-RestMethod -Uri 'https://crates.io/api/v1/crates/y901' -Headers @{ 'User-Agent' = $ua } -TimeoutSec 20
        $Version = $resp.crate.max_version
    }
    catch {
        Fail "查询 crates.io 最新版本失败（可用 -Version 指定）：$($_.Exception.Message)"
    }
}
if (-not $local) {
    if ($Version -notmatch '^\d+\.\d+\.\d+$') {
        Fail "版本号不是稳定 SemVer：$Version"
    }
    Write-Host "[consumer] 目标版本：y901 = $Version（registry，非 path）"
}

if (-not $WorkDir) {
    # **必须在仓库之外**：cargo 会把仓库目录内新建的 package 当成 workspace 成员
    # （实测 `cargo init target/consumer-smoke` 会往根 Cargo.toml 的 members 里追加一项，
    # 并让主 Cargo.lock 混入 registry 版本的 y901-*）。用仓库外独立目录最干净。
    # 目标仓库的构建工作目录不能落在 C 盘（用户/环境约束）：只在 D/E/F
    # 中挑选剩余空间至少 2 GiB 的磁盘；都不可用时要求显式 `-WorkDir`。
    $leaf = if ($local) { 'y901-consumer-local' } else { 'y901-consumer-smoke' }
    $candidates = @('D', 'E', 'F') | ForEach-Object {
        $driveName = $_
        $psDrive = Get-PSDrive -Name $driveName -PSProvider FileSystem -ErrorAction SilentlyContinue
        if ($null -eq $psDrive -or -not (Test-Path -LiteralPath "${driveName}:\")) {
            return
        }
        [pscustomobject]@{
            Drive = $driveName
            Free = [int64]$psDrive.Free
        }
    } | Sort-Object Free -Descending
    $chosen = $candidates | Where-Object { $_.Free -ge 2GB } | Select-Object -First 1
    if ($null -eq $chosen) {
        Fail '未找到 D/E/F 中剩余空间 >= 2 GiB 的磁盘；请显式传入非 C 盘的 -WorkDir。'
    }
    $WorkDir = Join-Path -Path "$($chosen.Drive):\" -ChildPath $leaf
}
$WorkDir = [System.IO.Path]::GetFullPath($WorkDir)
$workDrive = [System.IO.Path]::GetPathRoot($WorkDir)
if ($workDrive.StartsWith('C', [System.StringComparison]::OrdinalIgnoreCase)) {
    Fail "WorkDir 不得位于 C 盘（当前：$WorkDir）；请传入 D/E/F 盘目录。"
}
if (Test-Path $WorkDir) { Remove-Item $WorkDir -Recurse -Force }
New-Item -ItemType Directory -Path $WorkDir | Out-Null

Push-Location $WorkDir
try {
    # 生成工程自带空 `[workspace]`，即使调用方把 WorkDir 放在仓库内的
    # `target-*` 下，也不会被 Cargo 当成现有的 workspace 成员。
    $depLine = if ($local) {
        $facadePath = (Join-Path $PathRoot (Join-Path 'crates' 'y901')) -replace '\\', '/'
        "y901 = { path = `"$facadePath`" }"
    }
    else {
        "y901 = `"=$Version`""
    }
    $localBin = if ($local) {
        @"

[[bin]]
name = "local_014"
path = "src/local_014.rs"
"@
    }
    else {
        ''
    }

    # 手写 Cargo.toml/src，避免依赖 cargo init 的模板差异（也避免 cargo init 需要空目录的约束）。
    $cargoToml = @"
[package]
name = "y901_consumer"
version = "0.1.0"
edition = "2021"
publish = false

[workspace]

[features]
shaping = ["y901/shaping"]
a11y = ["y901/a11y"]
terminal = ["y901/terminal"]

[dependencies]
$depLine

[[bin]]
name = "prelude"
path = "src/prelude.rs"

[[bin]]
name = "components"
path = "src/components.rs"

[[bin]]
name = "shaping"
path = "src/shaping.rs"
required-features = ["shaping"]

[[bin]]
name = "a11y"
path = "src/a11y.rs"
required-features = ["a11y"]

[[bin]]
name = "terminal"
path = "src/terminal.rs"
required-features = ["terminal"]
$localBin
"@
    Write-Utf8NoBom (Join-Path $WorkDir 'Cargo.toml') $cargoToml
    New-Item -ItemType Directory -Path (Join-Path $WorkDir 'src') -Force | Out-Null

    $preludeRs = @'
use y901::prelude::*;

fn main() {
    let _options = Options::default();
    let _size = Size::new(1.0, 1.0);
    let runtime = y901::create_runtime();
    drop(runtime);
}
'@
    Write-Utf8NoBom (Join-Path $WorkDir 'src\prelude.rs') $preludeRs

    $componentsRs = @'
use y901::prelude::*;
use y901::ui::Flex;
use y901::widgets::{TableColumn, ToastAction};

fn main() {
    let table = Table::new("consumer.table")
        .column(TableColumn::flex("Name"))
        .column(TableColumn::fixed("Size", 96.0))
        .row(vec!["README.md".into(), "4 KiB".into()]);
    let palette = CommandPalette::new("consumer.palette");
    let picker = DatePicker::new("consumer.date");
    let toasts = ToastQueue::new("consumer.toasts");
    let _toast_action = ToastAction::new("Dismiss", y901::ui::Command::app(
        "consumer.toast.dismiss",
        y901::ui::Json::Null,
    ));
    let _tree = UiTree::new(Box::new(
        Flex::column("consumer.root")
            .push(Box::new(table))
            .push(Box::new(palette))
            .push(Box::new(picker))
            .push(Box::new(toasts)),
    ));
}
'@
    Write-Utf8NoBom (Join-Path $WorkDir 'src\components.rs') $componentsRs

    $shapingRs = @'
use y901::prelude::*;

fn no_font<'a>(_: u16) -> Option<&'a [u8]> {
    None
}

fn main() {
    let runtime = y901::create_runtime();
    drop(runtime);
    let _layout = y901::render::text::shape_text("abc مرحبا", 16.0, |_| Some(0), no_font);
    let _size = Size::new(1.0, 1.0);
}
'@
    Write-Utf8NoBom (Join-Path $WorkDir 'src\shaping.rs') $shapingRs

    $a11yRs = @'
use y901::prelude::*;

fn main() {
    let tree = UiTree::new(Box::new(TextLabel::new("consumer.a11y", "Y901")));
    let update = y901::a11y::to_tree_update(tree.snapshot());
    let _node_count = update.nodes.len();
}
'@
    Write-Utf8NoBom (Join-Path $WorkDir 'src\a11y.rs') $a11yRs

    $terminalRs = @'
use y901::terminal::TerminalWidget;

fn main() {
    let terminal = TerminalWidget::new("consumer.terminal", 80, 24).read_only();
    let _grid = terminal.grid();
}
'@
    Write-Utf8NoBom (Join-Path $WorkDir 'src\terminal.rs') $terminalRs

    if ($local) {
        $localRs = @'
use std::time::Duration;

use y901::prelude::*;
use y901::runtime::session::{SessionError, SessionEvent, WindowRequest};
use y901::ui::{Flex, Json};

fn inspect_event(event: SessionEvent) {
    match event {
        SessionEvent::Ended { error } => drop(error),
        SessionEvent::CloseVetoed { id } => { let _ = id; }
        SessionEvent::Opened { id } => { let _ = id; }
        SessionEvent::OpenFailed { id, error } => drop((id, error)),
        SessionEvent::Closed { id, error } => drop((id, error)),
        SessionEvent::CloseFailed { id, error } => drop((id, error)),
        SessionEvent::FocusFailed { id, error } => drop((id, error)),
        SessionEvent::WindowUpdateFailed { id, error } => drop((id, error)),
        SessionEvent::WindowStateFailed { id, state: _, error } => drop((id, error)),
    }
}

fn main() {
    let _status = StatusBar::new("consumer.status")
        .label("Status")
        .left("Ready")
        .right("UTF-8");
    let _accordion = Accordion::new(
        "consumer.accordion",
        vec![
            AccordionSection::with_content("Keyboard", "Tab moves focus."),
            AccordionSection::with_content("Windows", "Runtime updates are incremental."),
        ],
    )
    .mode(AccordionMode::Multiple);

    let mut tree = UiTree::new(Box::new(Flex::column("consumer.root")));
    let timer = tree.schedule_task(UiTask::app_after(
        Duration::from_millis(10),
        "consumer.tick",
        Json::Null,
    ));
    let _ = tree.cancel_timer(&timer);
    let shared = CancelToken::new();
    let _timer = tree.schedule_task(
        UiTask::node_after(Duration::from_millis(10), "consumer.root", "ping", Json::Null)
            .with_cancel_token(shared),
    );
    let _ = tree.next_timer_wait_after(Duration::ZERO);

    let attributes = WindowAttributes::new()
        .with_position(-20, 40)
        .with_min_size(320, 240)
        .with_max_size(1600, 1200)
        .with_resizable(true);
    let _ = attributes.validate();
    let _ = Options::default()
        .position(10, 20)
        .min_size(320, 240)
        .max_size(1600, 1200)
        .resizable(true)
        .with_window_attributes(attributes);
    let window_id = y901::runtime::session::WindowId::from_raw(1)
        .expect("non-zero window id");
    let _ = WindowRequest::Update {
        id: window_id,
        attributes,
        token: 1,
    };
    let _ = SessionError::InvalidWindowAttributes("consumer".into());
    let _ = inspect_event;
}
'@
        Write-Utf8NoBom (Join-Path $WorkDir 'src\local_014.rs') $localRs
    }

    $targetDir = Join-Path $WorkDir 'target'
    $env:CARGO_TARGET_DIR = $targetDir

    function Invoke-ConsumerCheck([string]$label, [string[]]$targets) {
        Write-Host "[consumer] check: $label"
        $cargoArgs = @('check', '--quiet') + $targets
        if ($Offline) { $cargoArgs += '--offline' }
        & cargo @cargoArgs 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) {
            Fail "$label 失败（退出码 $LASTEXITCODE）。看上面的 cargo 输出。"
        }
    }

    Invoke-ConsumerCheck 'prelude + create_runtime + real components' @(
        '--bin', 'prelude', '--bin', 'components'
    )
    Invoke-ConsumerCheck 'shaping feature' @('--features', 'shaping', '--bin', 'shaping')
    Invoke-ConsumerCheck 'a11y feature' @('--features', 'a11y', '--bin', 'a11y')
    Invoke-ConsumerCheck 'terminal feature' @('--features', 'terminal', '--bin', 'terminal')
    if ($local) {
        Invoke-ConsumerCheck '0.14 local APIs' @('--bin', 'local_014')
        Write-Host "[consumer] ok: $PathRoot 的 0.14 工作树通过 5 项下游检查"
    }
    else {
        Write-Host "[consumer] ok: crates.io 上的 y901 $Version 通过 4 项下游检查"
    }
}
finally {
    Pop-Location
}
exit 0
