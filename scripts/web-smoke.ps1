<#
.SYNOPSIS
  Web（T3）冒烟：构建 wasm → 真浏览器渲染 → 断言绘制、DPI、元素尺寸与真实交互正确。

.DESCRIPTION
  这是 Web 端**第一个真正的端到端验证**。此前只有"wasm32 能编译"与"宿主机纯函数单测"，
  DOM / canvas / rAF 的行为从来没在浏览器里被检查过。

  二十六步，每步都在本脚本里，失败即 EXIT 1：
    1. `cargo build -p y901-shell --target wasm32-unknown-unknown --release --features devtools`
       + `wasm-bindgen`（smoke 页面依赖调试探针；生产包默认不含这些导出）；
    2. `python -m http.server` 起在 www/，Chrome `--headless=new --screenshot` 抓图，
       用 `target/pngstats.py` 统计非背景像素（< 1% 判为 BLANK）；
    3. 打开 `www/smoke.html`（CSS 固定 400×300），用 `--force-device-scale-factor=2`
       验证 `canvas.width == 400 × dpr` —— 这一条直接检验 HiDPI 代码路径；
       再把 CSS 改成 320×200，验证 `ResizeObserver` 把背存储更新到 640×400。
    4. 打开 `www/interaction.html`，通过 CDP 真实点击 TextInput、键入 `Z`、
       按 Backspace；再发送真实 `Ctrl+Backspace` / `Ctrl+Delete`，确认按词删除
       只执行一次；读取只读语义树确认焦点和文本缓冲区都按预期变化；
       同页发送 touchStart / touchMove / touchEnd，确认触摸指针同样进入 Host；
       再同步派发 48 个 pointermove，确认 DOM 层只把一个最新移动送入 Host。
    5. 点击页面外部 `<input>` 输入 `X`，确认 Y901 的文本不变；再点回 canvas 输入 `Y`，
       验证焦点隔离与恢复。
    6. 同页通过 CDP `Input.imeSetComposition` 输入拼音 `ni`，确认预编辑串进入控件；
       再提交 `你`，确认正文更新且预编辑串清空。
   6b. 打开 `textarea.html`，点击多行 `TextArea`，确认真实焦点落在隐藏
       `<textarea>` 上并镜像全文/选区；再用 `imeSetComposition` 组字 `ni`、
       提交 `你`、插入换行、`Ctrl+A` 全选并替换整段正文，逐步核对 TextArea
       探针、隐藏 textarea 的 value/selection 与 `aria-hidden` 代理切换；
       同时读取 Chrome AXTree，断言多行代理为 `textbox`、名字“备注”、
       完整 value、`multiline=true` 且 `focused=true`。
    7. 同页发送 ArrowDown 的真实按下、autoRepeat 与释放，确认 keydown / repeat / keyup
       都穿过框架事件层。
    8. 用 CDP 真实文件拖放 3 个文件，确认浏览器 File 元数据进入 Host，状态行可见。
    8b. 打开 `a11y-form.html`，验证 FormField required / invalid 的焦点代理属性、
        稳定 `data-y901-live-region="true"` 标记的 alert live region、脱敏 group
        描述，以及敏感错误原文不进入 DOM / IME / AX 文本；并删除 IME 焦点节点/
        代理属性、清空 live region，确认同一语义帧恢复且空闲帧不重复公告；
        再删除整个 ARIA 容器与 role=none 内容层、用同 id 元素抢占，确认拓扑和
        委托 click 恢复；同 id IME 被替换时缓存旧节点必须自动恢复焦点并可直接键入。
    8c. 打开 ime-impostor.html，页面预置同 id `#y901-ime`。首次安装必须失败，
        页面节点保持所有权/焦点，且不得留下 runtime、ARIA 或键盘/剪贴板控制；
        删除抢占节点后用同一 canvas/实例重试必须成功，证明安装槽位已回滚，
        并验证新 IME 的 owner 变化和真实键入。
    9. 用 `a11y` feature 单独构建 `www/pkg-a11y`，读取 Chrome 无障碍树，确认隐藏
       ARIA 镜像暴露 application / textbox / button、可访问名字与值，镜像节点有稳定
       DOM id 且 `aria-activedescendant` 指向镜像内目标；同时确认真实焦点仍在
       Y901 的 IME 桥上，焦点代理只同步名字/描述、不复制原生 value、不抢焦点；
       并在 AX 目标节点上触发 DOM 委托 click，确认 `save` 命令恰好增加一次，
       且镜像焦点 / IME 桥焦点不被点击抢走。
   10. 同页用真实 Tab / Shift+Tab 遍历 Y901 控件，确认浏览器默认动作不把焦点带离
       `y901-ime`，ARIA 镜像的 `data-y901-focused` 与焦点代理名字/敏感描述同步更新。
   11. 继续 Tab 到表格，用 ArrowRight / ArrowDown / Home / End 验证活动单元格、
       焦点代理描述与 Chrome AXTree 的 aria-activedescendant 同步移动。
   12. 打开 collections.html，在专用 TreeView / ListView 页面验证 Tab、方向键、
       Home / End、可访问项名、焦点代理与 Chrome AXTree 活动后代同步。
   13. 打开 tabs.html，在专用标签栏页面验证 Tab、左右键循环、Home / End、
       `tablist` / `tab` 角色、`aria-selected`、焦点代理与 Chrome AXTree 活动页签同步。
  13b. 打开 a11y-dock.html，验证三条分隔条各自进入 Chrome AXTree（separator /
       orientation / 名字）、默认激活后 Dock 获得焦点与活动后代，方向键调整后
       DOM `aria-valuenow`、焦点代理描述和 Chrome AX 活动后代同步更新。
  13c. 打开 a11y-split.html，验证 SplitView 的 separator 角色、方向与初始比例，
       默认激活后分隔条自身获得焦点，方向键从 0.28 步进到 0.30 时
       `aria-valuenow`、AXTree 和焦点代理描述同步更新。
  13d. 打开 a11y-slider.html，验证 Slider 的 slider 角色、水平方向与 0..1
       范围，默认激活后滑杆自身获得焦点，方向键从 0.40 步进到 0.45 时
       `aria-valuenow`、AXTree 和焦点代理描述同步更新。
  13e. 打开 a11y-toggles.html，验证 Checkbox / Switch / RadioGroup 的
       checkbox / switch / radio 角色与 checked 状态；默认激活后焦点归控件，
       焦点代理分别播报"已勾选""已打开""当前单选按钮"；单选虚拟子项
       click 必须映射为 select(index)，并同步活动后代与 Chrome AXTree。
  13f. 打开 a11y-composite-focus.html，验证 Tabs / TreeView / ListView /
       Table / Accordion 的虚拟子项默认激活后父控件持焦；表格单元格与列头、
       手风琴头部同步活动后代和焦点代理，禁用手风琴节不得抢焦点。
  13g. 打开 a11y-date-picker.html，验证 DatePicker 的 combobox → grid 展开、
       活动日期格与焦点代理、上/下月按钮换月不提交、方向键 / PageUp /
       PageDown 导航、越界日期 no-op、选择后焦点归还，以及禁用控件不得打开
       弹层或抢焦。
    14. 打开 composites.html，验证 ComboBox 的 Enter 弹层、listbox / option、
       键盘选择、`aria-haspopup` / `aria-controls` 与命令回写；再验证
       MenuBar / menu / menuitem 的键盘打开、弹层关系、活动菜单项、命令回写
       与焦点恢复。
    15. 打开 overlays.html，验证 ContextMenu 的右键打开、方向键、Enter / Esc，
        以及 Dialog 的模态焦点陷阱、aria-modal、方向键切换按钮、Enter 提交、
        Esc 关闭和焦点恢复；每步核对隐藏 ARIA 镜像与 Chrome AXTree。
    16. 打开 fullscreen.html：无用户手势的 `set_fullscreen(true)` 必须被明确拒绝；
        再由真实按钮点击进入 canvas 全屏，读探针确认
        `document.fullscreenElement` 指向 canvas，最后退出并确认清空。
        无头环境 `fullscreenEnabled=false` 时明确 SKIP，不冒充通过。
    17. 启用 `webgl` feature 单独构建 `www/pkg-webgl`，打开 webgl.html：
        用 `y901_renderer_probe()` 确认 `renderer=webgl2` 且实例化场景就绪
        （自动回退 2D 或只走纹理上屏都不算通过）；同时读取
        `WEBGL_debug_renderer_info.UNMASKED_RENDERER_WEBGL`，默认拒绝
        SwiftShader/WARP 等软件渲染。验证首帧场景提交、无脏区帧 GPU/上传
        计数不增长、输入后实例/批次/图集统计非零。截图与同页 2D 基线做单通道
        容差 2、显著差异 ≤3% 的有界比较。再用 `WEBGL_lose_context` 真实丢失/
        恢复上下文，断言恢复事件、GPU 资源重建、恢复帧 full，并确认输入后
        重新进入实例化场景。
    17b. 打开 webgl-batches.html：多张图片与字形图集强制至少 5 个 GPU 批次，
         `renderer=webgl2`、`batches>=5`、`drawn>0`，输入 `admin -> adminZ`；
         WebGL2 截图与 `?renderer=2d` 基线做同样的有界像素比较。
    18. 打开 multi.html，同页挂载 left/right 两个 runtime：分别点击输入并核对
        实例级语义树/TextInput/事件探针；确认两份 ARIA 镜像各 41 个节点且
        ID/IDREF 命名空间正确；重复 runtime id/canvas 必须报错；销毁 left 后
        right 继续输入，最后把 left canvas 以 left2 重挂载并再次输入。
    19. 剪贴板降级：用 y901.test 主机映射打开 http（非安全上下文），确认
        navigator.clipboard 缺失、execCommand 存在；强制同步写失败后框架缓存仍
        更新且无未处理异常，再完成真实 Ctrl+C/V 双向回环。随后用 CDP 拒绝
        clipboard-read/write 权限，确认异步 writeText 拒绝被捕获，最后恢复
        execCommand 并再次完成双向回环。
    20. 打开 debug.html，验证开发者统一诊断快照：实例 / 语义树摘要 / 渲染器 /
        runtime 列表聚合正确；按需开启分阶段统计后可读到最近一帧阶段耗时与
        渲染计数器；原始滚轮事件计数增加；关闭统计立即清空旧样本，再开启
        后能重新采样；语义树生成显式标签，queryTree 的字符串 / 对象 / 谓词
        查询与 filterTree / role: 过滤均命中，过滤清空后恢复；选中 save 节点
        后能列出并点击 click action，API 与页面按钮都只让 Host 收到一次 save
        命令，非法节点 / 未声明 action 被安全拒绝且不产生命令。该 API 是
        开发诊断面，不作为业务稳定契约；页面实际包装调用
        `y901_debug_bundle_for` 生成诊断包，必须满足 schema=1、
        `privacy.textIncluded=false`、存在 `app.inspectorOpen`，且业务文本
        哨兵不进入序列化 JSON。
    20b. 再次打开 debug.html，以真实 Chrome Ctrl+S 与 autoRepeat keydown
        验证 UI actionTrace 的 shortcut：保存绑定命中且命令身份无 args，
        KeyRepeat 明确记录 repeatDisabled 且不重复派发 save；同步断言
        DOM 行仅含文本、actionTrace JSON 无 args，并保持既有默认动作闸门
        （注册 Ctrl+S 阻止、未注册 Ctrl+K 放行、repeat 阻止、Ctrl+V 放行）。
    20c. 打开 debug.html，从 user-in 连续 Tab 并记录语义树焦点路径：最后一项
        再 Tab 必须离开 Y901 到 canvas 外的真实 DOM 按钮，且语义树清空焦点；
        Shift+Tab 回到 IME 代理但不恢复旧焦点；再次 Tab 从实际树顺序首项开始，
        第二项继续前进。从第二项起用 autoRepeat Tab 连续走到倒数第二项 save，
        并用 hostEvents.keyRepeat 增量证明重复键确实 dispatch；再从 save 连续
        快速发两次 Tab，断言直接离开且不回绕首项。随后发真实 Alt+Left /
        Ctrl+PageUp，断言不被
        preventDefault、不进入 UiTree（hostEvents.keyDown 不增），Alt+Left
        确实触发同页 popstate。该验收失败必须是严格 smoke FAIL，不允许 SKIP。
    21. 打开 ticks.html，验证 Web rAF 循环会按统一节拍广播 `UiEvent::Tick`：
        debug.ticks / frames / uploadedFrames 在 250ms 内持续增长，有订阅者时
        tickPeriodMs=16；Spinner 与 Skeleton 的 canvas 像素 FNV 摘要必须变化。

  动态尺寸验收不能再用 `--dump-dom`：该模式不推进 rAF / ResizeObserver。
  这里通过 Chrome 调试端口 + `scripts/web-cdp-probe.mjs`（Node 22+ 内置 WebSocket）
  按真实时间等页面跑完，再读取 `document.title`；不引 puppeteer / playwright / npm 包。

.EXAMPLE
  pwsh scripts/web-smoke.ps1
  pwsh scripts/web-smoke.ps1 -Online       # 无本地 cargo 缓存/CI 时才联网构建
  pwsh scripts/web-smoke.ps1 -AllowSkip   # 本地能力受限：记录 SKIP，但明确标记为非发布级
  pwsh scripts/web-smoke.ps1 -KeepServer   # 不自动关服务，方便手动开浏览器看
  pwsh scripts/web-smoke.ps1 -AllowSoftwareWebgl  # 仅功能排障：显式允许 SwiftShader
#>
[CmdletBinding()]
param(
    [switch]$KeepServer,
    [switch]$AllowSoftwareWebgl,
    [switch]$AllowSkip,
    [switch]$SelfTest,
    # 默认离线；仅显式 -Online 时去掉 cargo --offline。
    [switch]$Online
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# The smoke bundles must use the same size-oriented release profile as the
# production web build, otherwise the budget check measures a debug-only
# artefact instead of what users download.
if ([string]::IsNullOrWhiteSpace($env:CARGO_PROFILE_RELEASE_OPT_LEVEL)) {
    $env:CARGO_PROFILE_RELEASE_OPT_LEVEL = 'z'
}

# Windows PowerShell 5.1 的 ConvertFrom-Json 会把高精度小数解析成 Decimal，
# PowerShell 7 则解析成 Double。两者都是合法 JSON 数字，不能只认其中一种。
function Test-Y901JsonNumber {
    param([object]$Value)
    return $Value -is [byte] -or $Value -is [sbyte] -or
        $Value -is [int16] -or $Value -is [uint16] -or
        $Value -is [int] -or $Value -is [uint32] -or
        $Value -is [long] -or $Value -is [uint64] -or
        $Value -is [single] -or $Value -is [double] -or
        $Value -is [decimal]
}

if ($SelfTest) {
    $cases = @(
        @{ Name = 'int'; Value = [int]7900; Want = $true },
        @{ Name = 'long'; Value = [long]7900; Want = $true },
        @{ Name = 'double'; Value = [double]7900.000000000001; Want = $true },
        @{ Name = 'decimal'; Value = [decimal]7900.000000000001; Want = $true },
        @{ Name = 'single'; Value = [single]7900.5; Want = $true },
        @{ Name = 'string'; Value = '7900'; Want = $false },
        @{ Name = 'null'; Value = $null; Want = $false },
        @{ Name = 'bool'; Value = $true; Want = $false }
    )
    $bad = @()
    foreach ($case in $cases) {
        $got = Test-Y901JsonNumber $case.Value
        if ($got -ne $case.Want) {
            $bad += "$($case.Name): want $($case.Want) got $got"
        }
    }
    $parsed = '{"total_frame":7900.000000000001}' | ConvertFrom-Json
    if (-not (Test-Y901JsonNumber $parsed.total_frame)) {
        $bad += "ConvertFrom-Json: $($parsed.total_frame.GetType().FullName)"
    }
    if ($bad.Count -gt 0) {
        Write-Output "[web-smoke] SELFTEST FAIL: $($bad -join '; ')"
        exit 1
    }
    Write-Output ("[web-smoke] SELFTEST PASS ($($PSVersionTable.PSVersion), " +
        "ConvertFrom-Json -> $($parsed.total_frame.GetType().Name))")
    exit 0
}

$cargoOffline = if ($Online) { @() } else { @('--offline') }
$cargoTargetDir = if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    Join-Path $root 'target'
} else {
    [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
}
$wasm = Join-Path $cargoTargetDir 'wasm32-unknown-unknown\release\y901_shell.wasm'
$skipLogPath = Join-Path $root 'target\web-smoke-skips.txt'
Remove-Item -LiteralPath $skipLogPath -Force -ErrorAction SilentlyContinue

# CI 的干净检出没有 `www/fonts/`（运行时字体不入库）。WebGL 图集验收需要真实
# 字形，否则上下文恢复后没有可重传的字形页，`gpuAtlasUploads` 永远是 0。
# 保留开发者自己的生产字体；只有缺失时才铺一个入库的 OFL 拉丁字体夹具。
$fontDir = Join-Path $root 'www\fonts'
$fontPath = Join-Path $fontDir 'default.ttf'
$webSmokeFont = Join-Path $root 'www\test-fonts\web-smoke-latin.ttf'
if (-not (Test-Path -LiteralPath $fontPath)) {
    if (-not (Test-Path -LiteralPath $webSmokeFont)) {
        throw "缺少 Web smoke 字体：$fontPath 与测试夹具 $webSmokeFont 都不存在"
    }
    New-Item -ItemType Directory -Force -Path $fontDir | Out-Null
    Copy-Item -LiteralPath $webSmokeFont -Destination $fontPath
    Write-Output "[web-smoke] 未发现本地字体，使用入库 OFL 测试字体：$webSmokeFont"
}

function Get-WebSmokeOutcome {
    param(
        [int]$FailCount,
        [int]$SkipCount,
        [bool]$AllowSkip
    )
    if ($FailCount -gt 0) {
        return [pscustomobject]@{ ExitCode = 1; Status = 'FAIL' }
    }
    if ($SkipCount -gt 0 -and -not $AllowSkip) {
        return [pscustomobject]@{ ExitCode = 2; Status = 'INCOMPLETE' }
    }
    if ($SkipCount -gt 0) {
        return [pscustomobject]@{ ExitCode = 0; Status = 'PASS (NON-RELEASE)' }
    }
    return [pscustomobject]@{ ExitCode = 0; Status = 'PASS' }
}

$allowSoftwareWebgl = [bool]$AllowSoftwareWebgl
if (-not $allowSoftwareWebgl -and
    $env:Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL -match '^(?i:1|true|yes|on)$') {
    $allowSoftwareWebgl = $true
}
if ($allowSoftwareWebgl) {
    Write-Output '[web-smoke] WARNING: 已允许软件/未知 WebGL；本次结果只能标记为非发布级'
}

# 证据日志统一 UTF-8：Windows 默认代码页会让 png-stats.py 的中文 VERDICT 行
# 在 Tee-Object 里变成 U+FFFD。这里同时约束 PowerShell 解码与 Python 自身输出。
$utf8 = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = $utf8
$OutputEncoding = $utf8
$env:PYTHONUTF8 = '1'
$env:PYTHONIOENCODING = 'utf-8'

$chrome = @(
    "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
    "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $chrome) {
    Write-Output '[web-smoke] FAIL: 没有 Chrome/Edge，端到端验证未执行（不是通过）'
    exit 1
}

# ---- wasm-bindgen CLI ----
. (Join-Path $PSScriptRoot 'wasm-bindgen-resolver.ps1')
try {
    $bindgenSelection = Resolve-WorkspaceWasmBindgen -Root $root -ExplicitPath $env:WASM_BINDGEN
} catch {
    Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
    exit 1
}
$bindgen = $bindgenSelection.Path
Write-Output ("[web-smoke] wasm-bindgen=$bindgen version=$($bindgenSelection.Version) " +
    "workspace-lock=$($bindgenSelection.ExpectedVersion)")

$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $node) {
    throw '需要 Node.js >= 22（动态 resize 验收使用内置 WebSocket）'
}

$prevEap = $ErrorActionPreference
$ErrorActionPreference = 'Continue'

$webBuildArgs = @(
    'build', '-p', 'y901-shell', '--release', '--target', 'wasm32-unknown-unknown',
    '--features', 'devtools'
) + $cargoOffline
Write-Output "==> cargo $($webBuildArgs -join ' ')"
& cargo @webBuildArgs 2>&1 | Select-Object -Last 3
$code = $LASTEXITCODE
if ($code -ne 0) { $ErrorActionPreference = $prevEap; throw "cargo build 失败（exit $code）" }

Write-Output '==> wasm-bindgen -> www/pkg'
& $bindgen $wasm --target web --out-dir 'www\pkg' --remove-name-section --remove-producers-section 2>&1 | Select-Object -Last 2
if ($LASTEXITCODE -ne 0) { $ErrorActionPreference = $prevEap; throw "wasm-bindgen 失败" }

$a11yBuildArgs = @(
    'build', '-p', 'y901-shell', '--release', '--target', 'wasm32-unknown-unknown',
    '--features', 'a11y,devtools'
) + $cargoOffline
Write-Output "==> cargo $($a11yBuildArgs -join ' ')"
& cargo @a11yBuildArgs 2>&1 | Select-Object -Last 3
$code = $LASTEXITCODE
if ($code -ne 0) { $ErrorActionPreference = $prevEap; throw "a11y cargo build 失败（exit $code）" }

Write-Output '==> wasm-bindgen -> www/pkg-a11y'
& $bindgen $wasm --target web --out-dir 'www\pkg-a11y' --remove-name-section --remove-producers-section 2>&1 | Select-Object -Last 2
if ($LASTEXITCODE -ne 0) { $ErrorActionPreference = $prevEap; throw "a11y wasm-bindgen 失败" }

$webglBuildArgs = @(
    'build', '-p', 'y901-shell', '--release', '--target', 'wasm32-unknown-unknown',
    '--features', 'webgl,devtools'
) + $cargoOffline
Write-Output "==> cargo $($webglBuildArgs -join ' ')"
& cargo @webglBuildArgs 2>&1 | Select-Object -Last 3
$code = $LASTEXITCODE
if ($code -ne 0) { $ErrorActionPreference = $prevEap; throw "webgl cargo build 失败（exit $code）" }

Write-Output '==> wasm-bindgen -> www/pkg-webgl'
& $bindgen $wasm --target web --out-dir 'www\pkg-webgl' --remove-name-section --remove-producers-section 2>&1 | Select-Object -Last 2
if ($LASTEXITCODE -ne 0) { $ErrorActionPreference = $prevEap; throw "webgl wasm-bindgen 失败" }

function Assert-SmokeDevToolsExports {
    param(
        [string]$DtsPath,
        [string]$Label
    )
    $dts = Get-Content -LiteralPath $DtsPath -Raw
    foreach ($fn in @(
            'y901_tree_probe',
            'y901_tree_probe_for',
            'y901_tree_action_for',
            'y901_debug_snapshot',
            'y901_debug_snapshot_for',
            'y901_debug_bundle',
            'y901_debug_bundle_for',
            'y901_debug_runtimes'
        )) {
        if ($dts -notmatch [regex]::Escape("export function $fn")) {
            $ErrorActionPreference = $prevEap
            throw "$Label 缺少 smoke 调试导出：$fn"
        }
    }
}
Assert-SmokeDevToolsExports -DtsPath 'www\pkg\y901_shell.d.ts' -Label 'www\pkg'
Assert-SmokeDevToolsExports -DtsPath 'www\pkg-a11y\y901_shell.d.ts' -Label 'www\pkg-a11y'
Assert-SmokeDevToolsExports -DtsPath 'www\pkg-webgl\y901_shell.d.ts' -Label 'www\pkg-webgl'

# WebGL 是独立预算：默认/a11y 由 web-build 检查，WebGL 只在 smoke 路径构建。
$budgetRunner = if (Get-Command pwsh -ErrorAction SilentlyContinue) { 'pwsh' } else { 'powershell' }
& $budgetRunner -NoProfile -File (Join-Path $PSScriptRoot 'check-wasm-budgets.ps1') -RequiredBundle webgl
if ($LASTEXITCODE -ne 0) {
    $ErrorActionPreference = $prevEap
    throw "WebGL wasm bundle budget failed (exit $LASTEXITCODE)"
}

# ---- 静态服务 ----
$port = 8700 + (Get-Random -Maximum 200)
$py = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $py) { $ErrorActionPreference = $prevEap; throw '需要 python 起静态服务' }
$server = Start-Process -FilePath $py -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
    -WorkingDirectory (Join-Path $root 'www') -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 2

function Invoke-Chrome {
    param(
        [string]$Url,
        [string]$Shot,
        [string]$Scale = '1',
        [string]$Profile,
        [switch]$NoDisableGpu,
        [string[]]$ExtraArgs = @()
    )
    $args = @(
        '--headless=new'
    )
    if (-not $NoDisableGpu) { $args += '--disable-gpu' }
    $args += $ExtraArgs
    $args += @(
        '--no-sandbox', '--hide-scrollbars',
        '--window-size=800,600', '--virtual-time-budget=20000',
        "--force-device-scale-factor=$Scale", "--user-data-dir=$Profile"
    )
    $args += "--screenshot=$Shot"
    $args += $Url
    & $chrome @args 2>&1 | Out-String
}

function Invoke-CdpDebugBundleProbe {
    param(
        [Parameter(Mandatory)][int]$DebugPort,
        [Parameter(Mandatory)][string]$UrlFragment
    )
    $fragmentBase64 = [Convert]::ToBase64String(
        [Text.Encoding]::UTF8.GetBytes($UrlFragment))
    $bundleScript = @'
import process from 'node:process';

const port = __DEBUG_PORT__;
const fragment = Buffer.from('__URL_FRAGMENT_B64__', 'base64').toString('utf8');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function findTarget() {
  const deadline = Date.now() + 10000;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`);
      if (response.ok) {
        const targets = await response.json();
        const target = targets.find(
          (entry) => entry.type === 'page' && entry.url.includes(fragment)
        );
        if (target) return target;
      }
    } catch {
      // Chrome 可能还在启动，继续等待。
    }
    await sleep(100);
  }
  throw new Error(`没有找到 URL 含 ${fragment} 的页面目标`);
}

function connect(url) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(url);
    const pending = new Map();
    let nextId = 1;
    let opened = false;
    const failPending = (error) => {
      for (const entry of pending.values()) {
        clearTimeout(entry.timer);
        entry.reject(error);
      }
      pending.clear();
    };
    ws.addEventListener('message', (event) => {
      let message;
      try {
        message = JSON.parse(String(event.data));
      } catch {
        return;
      }
      const entry = pending.get(message.id);
      if (!entry) return;
      pending.delete(message.id);
      clearTimeout(entry.timer);
      if (message.error) entry.reject(new Error(message.error.message));
      else entry.resolve(message.result);
    });
    ws.addEventListener('error', () => {
      const error = new Error('CDP WebSocket 连接失败');
      failPending(error);
      if (!opened) reject(error);
    });
    ws.addEventListener('close', () => {
      const error = new Error('CDP WebSocket 已关闭');
      failPending(error);
      if (!opened) reject(error);
    });
    ws.addEventListener('open', () => {
      opened = true;
      resolve({
        close: () => ws.close(),
        send: (method, params = {}) =>
          new Promise((done, fail) => {
            const id = nextId++;
            const timer = setTimeout(() => {
              pending.delete(id);
              fail(new Error(`CDP 命令超时：${method}`));
            }, 10000);
            pending.set(id, { resolve: done, reject: fail, timer });
            ws.send(JSON.stringify({ id, method, params }));
          }),
      });
    });
  });
}

async function main() {
  const target = await findTarget();
  const cdp = await connect(target.webSocketDebuggerUrl);
  try {
    const evaluate = async (expression) => {
      const result = await cdp.send('Runtime.evaluate', {
        expression,
        returnByValue: true,
        awaitPromise: true,
      });
      if (result.exceptionDetails) {
        throw new Error(
          result.exceptionDetails.exception?.description ??
            result.exceptionDetails.text ??
            'Runtime.evaluate 抛异常'
        );
      }
      return result.result?.value;
    };

    const deadline = Date.now() + 10000;
    let ready = false;
    while (Date.now() < deadline) {
      const state = await evaluate(`(() => {
        const api = window.y901Dev;
        return {
          ready: Boolean(api?.ready),
          hasBundle: typeof api?.bundle === 'function'
        };
      })()`);
      ready = Boolean(state?.ready && state?.hasBundle);
      if (ready) break;
      await sleep(100);
    }
    if (!ready) throw new Error('debug.html 的 y901Dev.bundle 未就绪');

    const result = await evaluate(`(async () => {
      const api = window.y901Dev;
      const secret = 'Y901_BUNDLE_SECRET_901';
      const report = api.dispatchTree('user-in', 'set_text', { text: secret });
      await new Promise((resolve) => setTimeout(resolve, 120));
      const find = (node, id) => {
        if (!node || typeof node !== 'object') return null;
        if (node.id === id) return node;
        for (const child of Array.isArray(node.children) ? node.children : []) {
          const hit = find(child, id);
          if (hit) return hit;
        }
        for (const popup of Array.isArray(node.popups) ? node.popups : []) {
          const hit = find(popup, id);
          if (hit) return hit;
        }
        return null;
      };
      const treeValue = String(find(api.tree(), 'user-in')?.value ?? '');
      const bundle = api.bundle();
      return {
        report,
        secret,
        treeValue,
        bundle,
        serialized: JSON.stringify(bundle)
      };
    })()`);
    process.stdout.write(`CDP_BUNDLE_RESULT=${JSON.stringify(result)}\n`);
  } finally {
    cdp.close();
  }
}

main().catch((error) => {
  console.error(`CDP_BUNDLE_ERROR=${error.message}`);
  process.exit(1);
});
'@
    $bundleScript = $bundleScript.Replace('__DEBUG_PORT__', [string]$DebugPort)
    $bundleScript = $bundleScript.Replace('__URL_FRAGMENT_B64__', $fragmentBase64)

    $probeOut = & $node '--input-type=module' '-e' $bundleScript 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "调试诊断包 CDP 探针失败 —— $($probeOut.Trim())"
    }
    $probeLine = ($probeOut -split "`r?`n" |
        Where-Object { $_ -like 'CDP_BUNDLE_RESULT=*' } |
        Select-Object -Last 1)
    if (-not $probeLine) {
        throw "调试诊断包 CDP 探针没有返回结果 —— $($probeOut.Trim())"
    }
    return $probeLine.Substring('CDP_BUNDLE_RESULT='.Length) | ConvertFrom-Json
}

function Invoke-CdpProbe {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$UrlFragment,
        [string]$Scale = '1',
        [string]$Mode = 'title',
        [int]$TimeoutMs = 15000,
        [switch]$NoDisableGpu,
        [switch]$AssertDebugBundle,
        [string[]]$ExtraArgs = @()
    )
    $targetRoot = [IO.Path]::GetFullPath((Join-Path $root 'target'))
    $profilePath = [IO.Path]::GetFullPath((Join-Path $targetRoot "chrome-prof-$Name"))
    # 递归清理前确认目标仍在 target/ 内，避免配置路径异常时删到别处。
    $targetPrefix = $targetRoot.TrimEnd([IO.Path]::DirectorySeparatorChar) +
        [IO.Path]::DirectorySeparatorChar
    if (-not $profilePath.StartsWith($targetPrefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "拒绝清理 target 之外的 Chrome profile：$profilePath"
    }
    Remove-Item -LiteralPath $profilePath -Recurse -Force -ErrorAction SilentlyContinue

    $chromeArgs = @(
        '--headless=new'
    )
    if (-not $NoDisableGpu) { $chromeArgs += '--disable-gpu' }
    $chromeArgs += $ExtraArgs
    $chromeArgs += @(
        '--no-sandbox', '--hide-scrollbars',
        '--disable-background-timer-throttling',
        '--disable-backgrounding-occluded-windows',
        '--disable-renderer-backgrounding',
        '--window-size=1000,700', "--force-device-scale-factor=$Scale",
        '--remote-debugging-port=0', '--remote-allow-origins=*',
        "--user-data-dir=$profilePath", $Url
    )
    $chromeProc = Start-Process -FilePath $chrome -ArgumentList $chromeArgs -PassThru -WindowStyle Hidden
    try {
        $devtoolsFile = Join-Path $profilePath 'DevToolsActivePort'
        $debugPort = 0
        for ($i = 0; $i -lt 100; $i++) {
            if (Test-Path -LiteralPath $devtoolsFile) {
                $first = Get-Content -LiteralPath $devtoolsFile -TotalCount 1 -ErrorAction SilentlyContinue
                if ($first -and [int]::TryParse($first, [ref]$debugPort)) { break }
            }
            Start-Sleep -Milliseconds 100
        }
        if ($debugPort -le 0) { throw 'Chrome 调试端口未就绪' }

        $probeOut = & $node 'scripts\web-cdp-probe.mjs' "$debugPort" $UrlFragment "$TimeoutMs" $Mode 2>&1 |
            Out-String
        if ($LASTEXITCODE -ne 0) {
            throw "CDP 探针失败 —— $($probeOut.Trim())"
        }
        $probeLine = ($probeOut -split "`r?`n" |
            Where-Object { $_ -like 'CDP_RESULT=*' } |
            Select-Object -Last 1)
        if (-not $probeLine) {
            throw "CDP 探针没有返回结果 —— $($probeOut.Trim())"
        }
        $result = $probeLine.Substring('CDP_RESULT='.Length) | ConvertFrom-Json
        if ($AssertDebugBundle) {
            $bundleProbe = Invoke-CdpDebugBundleProbe -DebugPort $debugPort `
                -UrlFragment $UrlFragment
            if (-not [bool]$bundleProbe.report.ok -or
                [string]$bundleProbe.treeValue -cne [string]$bundleProbe.secret) {
                throw ("诊断包哨兵没有真实进入业务树：" +
                    "report=$($bundleProbe.report | ConvertTo-Json -Compress) " +
                    "treeValue=$($bundleProbe.treeValue)")
            }
            $bundle = $bundleProbe.bundle
            if ([int]$bundle.schemaVersion -ne 1) {
                throw "诊断包 schemaVersion 错误：$($bundle.schemaVersion)"
            }
            if ($null -eq $bundle.privacy) {
                throw '诊断包缺少 privacy 对象'
            }
            $privacyKeys = @($bundle.privacy.PSObject.Properties.Name)
            if ($privacyKeys -notcontains 'textIncluded' -or
                $bundle.privacy.textIncluded -isnot [bool] -or
                $bundle.privacy.textIncluded -ne $false) {
                throw ("诊断包 privacy.textIncluded 必须为 false：" +
                    "$($bundle.privacy.textIncluded)")
            }
            if ($null -eq $bundle.app) {
                throw '诊断包缺少 app 对象'
            }
            $appKeys = @($bundle.app.PSObject.Properties.Name)
            if ($appKeys -notcontains 'inspectorOpen' -or
                $bundle.app.inspectorOpen -isnot [bool]) {
                throw ("诊断包缺少布尔 app.inspectorOpen：" +
                    "$($bundle.app | ConvertTo-Json -Compress)")
            }
            $serialized = [string]$bundleProbe.serialized
            $secret = [string]$bundleProbe.secret
            if ($serialized.Contains($secret)) {
                throw "诊断包泄漏业务文本哨兵：$secret"
            }
            $result | Add-Member -NotePropertyName bundleSchemaVersion `
                -NotePropertyValue ([int]$bundle.schemaVersion)
            $result | Add-Member -NotePropertyName bundleTextIncluded `
                -NotePropertyValue ([bool]$bundle.privacy.textIncluded)
            $result | Add-Member -NotePropertyName bundleInspectorOpenPresent `
                -NotePropertyValue ($appKeys -contains 'inspectorOpen')
            $result | Add-Member -NotePropertyName bundleInspectorOpen `
                -NotePropertyValue ([bool]$bundle.app.inspectorOpen)
            $result | Add-Member -NotePropertyName bundleSecretAbsent `
                -NotePropertyValue (-not $serialized.Contains($secret))
        }
        return $result
    } finally {
        Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
    }
}

function Test-A11yDockProbe {
    param([Parameter(Mandatory)]$Probe)

    $steps = @($Probe.steps)
    $keys = @('initial', 'click-left', 'left +16', 'click-bottom', 'bottom +16')
    if ($steps.Count -ne $keys.Count) {
        return "Dock 分隔条步骤数应为 $($keys.Count)，实际 $($steps.Count)"
    }
    for ($i = 0; $i -lt $keys.Count; $i++) {
        if ([string]$steps[$i].key -ne $keys[$i]) {
            return "Dock 第 $($i + 1) 步应为 $($keys[$i])，实际 $([string]$steps[$i].key)"
        }
    }

    $wanted = @(
        [pscustomobject]@{ Id = 'dock-demo#split-left'; Label = '左侧分隔条'; Orientation = 'vertical'; Value = '200' },
        [pscustomobject]@{ Id = 'dock-demo#split-right'; Label = '右侧分隔条'; Orientation = 'vertical'; Value = '240' },
        [pscustomobject]@{ Id = 'dock-demo#split-bottom'; Label = '底部分隔条'; Orientation = 'horizontal'; Value = '120' }
    )
    $separators = @($steps[0].separators)
    if ($separators.Count -ne 3) {
        return "Dock 初始分隔条数应为 3，实际 $($separators.Count)"
    }
    foreach ($want in $wanted) {
        $separator = @($separators | Where-Object { [string]$_.id -eq $want.Id }) |
            Select-Object -First 1
        if (-not $separator) {
            return "缺少分隔条 $($want.Id)"
        }
        if ([string]$separator.label -ne $want.Label -or
            [string]$separator.orientation -ne $want.Orientation) {
            return ("分隔条 $($want.Id) 名称/方向不对：" +
                "$([string]$separator.label)/$([string]$separator.orientation)")
        }
        $value = [double]$separator.valueNow
        $min = [double]$separator.valueMin
        $max = [double]$separator.valueMax
        if ([string]$separator.valueNow -ne $want.Value -or
            [string]$separator.valueText -ne $want.Value) {
            return ("分隔条 $($want.Id) 当前值不对：" +
                "$([string]$separator.valueNow)/$([string]$separator.valueText)")
        }
        if ($min -le 0 -or $max -le $min -or $value -lt $min -or $value -gt $max) {
            return ("分隔条 $($want.Id) 范围不合法：value=$value min=$min max=$max")
        }
        $actions = @(([string]$separator.actions) -split '\s+' |
            Where-Object { $_ -ne '' })
        foreach ($action in @('click', 'step', 'set_value')) {
            if ($actions -notcontains $action) {
                return "分隔条 $($want.Id) 缺少动作 $action"
            }
        }
    }

    $axSeparators = @($Probe.axSeparators)
    if ($axSeparators.Count -ne 3 -or
        ([int]$Probe.axRoleCounts.separator + [int]$Probe.axRoleCounts.splitter) -ne 3) {
        return ("Chrome AX 分隔条数应为 3，实际 DOM=$($axSeparators.Count) " +
            "separator=$([int]$Probe.axRoleCounts.separator) " +
            "splitter=$([int]$Probe.axRoleCounts.splitter)")
    }
    foreach ($want in $wanted) {
        $node = @($axSeparators | Where-Object { [string]$_.name -eq $want.Label }) |
            Select-Object -First 1
        if (-not $node) {
            return "Chrome AX 缺少分隔条 $($want.Label)"
        }
        if (@('separator', 'splitter') -notcontains [string]$node.role -or
            [string]$node.orientation -ne $want.Orientation) {
            return ("Chrome AX 分隔条角色/方向不对：" +
                "$([string]$node.role)/$([string]$node.orientation)")
        }
    }

    $checks = @(
        [pscustomobject]@{ Target = 'split-left'; Label = '左侧分隔条'; Orientation = '垂直'; Value = '200'; AxName = '左侧分隔条' },
        [pscustomobject]@{ Target = 'split-left'; Label = '左侧分隔条'; Orientation = '垂直'; Value = '216'; AxName = '左侧分隔条' },
        [pscustomobject]@{ Target = 'split-bottom'; Label = '底部分隔条'; Orientation = '水平'; Value = '120'; AxName = '底部分隔条' },
        [pscustomobject]@{ Target = 'split-bottom'; Label = '底部分隔条'; Orientation = '水平'; Value = '136'; AxName = '底部分隔条' }
    )
    for ($i = 0; $i -lt $checks.Count; $i++) {
        $step = $steps[$i + 1]
        $want = $checks[$i]
        $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
        if ([string]$step.activeId -ne 'y901-ime' -or
            $focusedIds.Count -ne 1 -or $focusedIds[0] -ne 'dock-demo') {
            return ("Dock 第 $($i + 2) 步真实/镜像焦点不对：" +
                "active=$([string]$step.activeId) mirror=$($focusedIds -join ',')")
        }
        if (-not [bool]$step.dockFocused -or
            [string]$step.dockActive.targetId -notlike "*$($want.Target)" -or
            -not [bool]$step.dockActive.valid -or
            [string]$step.dockActive.role -ne 'separator') {
            return ("Dock 第 $($i + 2) 步活动分隔条不对：" +
                "$([string]$step.dockActive.targetId)/$([string]$step.dockActive.role)")
        }
        if ([string]$step.proxy.proxyId -ne 'dock-demo' -or
            [string]$step.proxy.label -ne '停靠区') {
            return ("Dock 第 $($i + 2) 步焦点代理身份不对：" +
                "$([string]$step.proxy.proxyId)/$([string]$step.proxy.label)")
        }
        $description = [string]$step.proxy.description
        if ($description -notmatch [regex]::Escape("当前分隔条：$($want.Label)") -or
            $description -notmatch [regex]::Escape($want.Orientation) -or
            $description -notmatch [regex]::Escape("当前值：$($want.Value)")) {
            return "Dock 第 $($i + 2) 步焦点代理描述不对：'$description'"
        }
        $related = @($step.axDockActive.relatedNodes)
        if ($related.Count -ne 1 -or
            [string]$related[0].name -ne $want.AxName -or
            @('separator', 'splitter') -notcontains [string]$related[0].role) {
            return ("Dock 第 $($i + 2) 步 Chrome AX 活动分隔条不对：" +
                "$(@($related | ForEach-Object { [string]$_.name }) -join ',')")
        }
        if ([string]$step.axFocus.role -ne 'textbox' -or
            [string]$step.axFocus.name -ne '停靠区' -or
            [string]$step.axFocus.description -notmatch
                [regex]::Escape("当前值：$($want.Value)")) {
            return ("Dock 第 $($i + 2) 步 Chrome AX 焦点代理不对：" +
                "$([string]$step.axFocus.role)/$([string]$step.axFocus.name)/" +
                "'$([string]$step.axFocus.description)'")
        }
        $separator = @($step.separators | Where-Object {
                [string]$_.id -like "*$($want.Target)"
            }) | Select-Object -First 1
        if ([string]$separator.valueNow -ne $want.Value -or
            [string]$separator.valueText -ne $want.Value) {
            return ("Dock 第 $($i + 2) 步 ARIA 数值不对：" +
                "$([string]$separator.valueNow)/$([string]$separator.valueText)")
        }
    }
    return ''
}

function Test-A11ySplitProbe {
    param([Parameter(Mandatory)]$Probe)

    $steps = @($Probe.steps)
    $keys = @('initial', 'click', 'right +2%')
    if ($steps.Count -ne $keys.Count) {
        return "SplitView 步骤数应为 $($keys.Count)，实际 $($steps.Count)"
    }
    for ($i = 0; $i -lt $keys.Count; $i++) {
        if ([string]$steps[$i].key -ne $keys[$i]) {
            return "SplitView 第 $($i + 1) 步应为 $($keys[$i])，实际 $([string]$steps[$i].key)"
        }
    }

    $initial = $steps[0].separator
    if (-not $initial -or
        [string]$initial.id -ne 'split-demo' -or
        [string]$initial.label -ne '编辑分栏' -or
        [string]$initial.orientation -ne 'vertical' -or
        [string]$initial.valueNow -ne '0.28' -or
        [string]$initial.valueText -ne '0.28') {
        return ("SplitView 初始分隔条语义不对：" +
            "$($initial | ConvertTo-Json -Depth 5 -Compress)")
    }
    if ([double]$initial.valueMin -ne 0 -or
        [double]$initial.valueMax -ne 1) {
        return ("SplitView 比例范围应为 0..1，实际 " +
            "$([string]$initial.valueMin)..$([string]$initial.valueMax)")
    }
    $actions = @(([string]$initial.actions) -split '\s+' |
        Where-Object { $_ -ne '' })
    foreach ($action in @('click', 'step', 'set_ratio')) {
        if ($actions -notcontains $action) {
            return "SplitView 分隔条缺少动作 $action"
        }
    }

    $axSeparators = @($Probe.axSeparators)
    if ($axSeparators.Count -ne 1 -or
        ([int]$Probe.axRoleCounts.separator + [int]$Probe.axRoleCounts.splitter) -ne 1) {
        return ("Chrome AX SplitView 分隔条数应为 1，实际 DOM=$($axSeparators.Count) " +
            "separator=$([int]$Probe.axRoleCounts.separator) " +
            "splitter=$([int]$Probe.axRoleCounts.splitter)")
    }
    $ax = $axSeparators[0]
    if (@('separator', 'splitter') -notcontains [string]$ax.role -or
        [string]$ax.name -ne '编辑分栏' -or
        [string]$ax.orientation -ne 'vertical') {
        return ("Chrome AX SplitView 角色/名字/方向不对：" +
            "$([string]$ax.role)/$([string]$ax.name)/$([string]$ax.orientation)")
    }

    $checks = @(
        [pscustomobject]@{ Key = 'click'; Value = '0.28' },
        [pscustomobject]@{ Key = 'right +2%'; Value = '0.30' }
    )
    for ($i = 0; $i -lt $checks.Count; $i++) {
        $step = $steps[$i + 1]
        $want = $checks[$i]
        $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
        if ([string]$step.activeId -ne 'y901-ime' -or
            $focusedIds.Count -ne 1 -or $focusedIds[0] -ne 'split-demo') {
            return ("SplitView 第 $($i + 2) 步真实/镜像焦点不对：" +
                "active=$([string]$step.activeId) mirror=$($focusedIds -join ',')")
        }
        if ([string]$step.proxy.proxyId -ne 'split-demo' -or
            [string]$step.proxy.label -ne '编辑分栏') {
            return ("SplitView 第 $($i + 2) 步焦点代理身份不对：" +
                "$([string]$step.proxy.proxyId)/$([string]$step.proxy.label)")
        }
        $description = [string]$step.proxy.description
        if ($description -notmatch [regex]::Escape('分隔条') -or
            $description -notmatch [regex]::Escape('垂直') -or
            $description -notmatch [regex]::Escape("当前值：$($want.Value)")) {
            return "SplitView 第 $($i + 2) 步焦点代理描述不对：'$description'"
        }
        if ([string]$step.separator.valueNow -ne $want.Value -or
            [string]$step.separator.valueText -ne $want.Value) {
            return ("SplitView 第 $($i + 2) 步 ARIA 数值不对：" +
                "$([string]$step.separator.valueNow)/$([string]$step.separator.valueText)")
        }
    }
    return ''
}

function Test-A11ySliderProbe {
    param([Parameter(Mandatory)]$Probe)

    $steps = @($Probe.steps)
    $keys = @('initial', 'click', 'right +5%')
    if ($steps.Count -ne $keys.Count) {
        return "Slider 步骤数应为 $($keys.Count)，实际 $($steps.Count)"
    }
    for ($i = 0; $i -lt $keys.Count; $i++) {
        if ([string]$steps[$i].key -ne $keys[$i]) {
            return "Slider 第 $($i + 1) 步应为 $($keys[$i])，实际 $([string]$steps[$i].key)"
        }
    }

    $initial = $steps[0].slider
    if (-not $initial -or
        [string]$initial.role -ne 'slider' -or
        [string]$initial.label -ne '音量' -or
        [string]$initial.orientation -ne 'horizontal' -or
        [string]$initial.valueNow -ne '0.40' -or
        [string]$initial.valueText -ne '0.40') {
        return ("Slider 初始滑杆语义不对：" +
            "$($initial | ConvertTo-Json -Depth 5 -Compress)")
    }
    if ([double]$initial.valueMin -ne 0 -or
        [double]$initial.valueMax -ne 1) {
        return ("Slider 值范围应为 0..1，实际 " +
            "$([string]$initial.valueMin)..$([string]$initial.valueMax)")
    }
    $actions = @(([string]$initial.actions) -split '\s+' |
        Where-Object { $_ -ne '' })
    foreach ($action in @('click', 'step', 'set_value')) {
        if ($actions -notcontains $action) {
            return "Slider 缺少动作 $action"
        }
    }

    $axSliders = @($Probe.axSliders)
    if ($axSliders.Count -ne 1 -or [int]$Probe.axRoleCounts.slider -ne 1) {
        return ("Chrome AX Slider 数应为 1，实际 DOM=$($axSliders.Count) " +
            "slider=$([int]$Probe.axRoleCounts.slider)")
    }
    $ax = $axSliders[0]
    if ([string]$ax.role -ne 'slider' -or
        [string]$ax.name -ne '音量' -or
        [string]$ax.orientation -ne 'horizontal') {
        return ("Chrome AX Slider 角色/名字/方向不对：" +
            "$([string]$ax.role)/$([string]$ax.name)/$([string]$ax.orientation)")
    }

    $checks = @(
        [pscustomobject]@{ Key = 'click'; Value = '0.40' },
        [pscustomobject]@{ Key = 'right +5%'; Value = '0.45' }
    )
    for ($i = 0; $i -lt $checks.Count; $i++) {
        $step = $steps[$i + 1]
        $want = $checks[$i]
        $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
        if ([string]$step.activeId -ne 'y901-ime' -or
            $focusedIds.Count -ne 1 -or $focusedIds[0] -ne 'slider-demo') {
            return ("Slider 第 $($i + 2) 步真实/镜像焦点不对：" +
                "active=$([string]$step.activeId) mirror=$($focusedIds -join ',')")
        }
        if ([string]$step.proxy.proxyId -ne 'slider-demo' -or
            [string]$step.proxy.label -ne '音量') {
            return ("Slider 第 $($i + 2) 步焦点代理身份不对：" +
                "$([string]$step.proxy.proxyId)/$([string]$step.proxy.label)")
        }
        $description = [string]$step.proxy.description
        if ($description -notmatch [regex]::Escape('滑块') -or
            $description -notmatch [regex]::Escape('水平') -or
            $description -notmatch [regex]::Escape("当前值：$($want.Value)")) {
            return "Slider 第 $($i + 2) 步焦点代理描述不对：'$description'"
        }
        if ([string]$step.slider.valueNow -ne $want.Value -or
            [string]$step.slider.valueText -ne $want.Value) {
            return ("Slider 第 $($i + 2) 步 ARIA 数值不对：" +
                "$([string]$step.slider.valueNow)/$([string]$step.slider.valueText)")
        }
    }
    return ''
}

function Test-A11yTogglesProbe {
    param([Parameter(Mandatory)]$Probe)

    $steps = @($Probe.steps)
    $keys = @('initial', 'checkbox on', 'switch on', 'radio -> daily')
    if ($steps.Count -ne $keys.Count) {
        return "Toggles 步骤数应为 $($keys.Count)，实际 $($steps.Count)"
    }
    for ($i = 0; $i -lt $keys.Count; $i++) {
        if ([string]$steps[$i].key -ne $keys[$i]) {
            return "Toggles 第 $($i + 1) 步应为 $($keys[$i])，实际 $([string]$steps[$i].key)"
        }
    }

    $initial = $steps[0]
    if (-not $initial.checkbox -or
        [string]$initial.checkbox.role -ne 'checkbox' -or
        [string]$initial.checkbox.label -ne '启用同步' -or
        [string]$initial.checkbox.checked -ne 'false') {
        return ("Checkbox 初始语义不对：" +
            "$($initial.checkbox | ConvertTo-Json -Depth 5 -Compress)")
    }
    $checkboxActions = @(([string]$initial.checkbox.actions) -split '\s+' |
        Where-Object { $_ -ne '' })
    # `click` 由 checkbox 角色在 Web 默认激活层合成；语义声明的是 toggle。
    foreach ($action in @('toggle')) {
        if ($checkboxActions -notcontains $action) {
            return "Checkbox 缺少动作 $action"
        }
    }
    if (-not $initial.switch -or
        [string]$initial.switch.role -ne 'switch' -or
        [string]$initial.switch.label -ne '自动保存' -or
        [string]$initial.switch.checked -ne 'false') {
        return ("Switch 初始语义不对：" +
            "$($initial.switch | ConvertTo-Json -Depth 5 -Compress)")
    }

    $radios = @($initial.radios)
    if ($radios.Count -ne 3 -or
        [string]$radios[0].label -ne '稳定版' -or
        [string]$radios[1].label -ne '测试版' -or
        [string]$radios[2].label -ne '每日构建' -or
        [string]$radios[0].checked -ne 'true' -or
        [string]$radios[1].checked -ne 'false' -or
        [string]$radios[2].checked -ne 'false') {
        return ("RadioGroup 单选项初始状态不对：" +
            "$($radios | ConvertTo-Json -Depth 5 -Compress)")
    }
    if ([string]$initial.radioGroup.role -ne 'radiogroup' -or
        [string]$initial.radioGroup.label -ne '更新通道' -or
        -not [bool]$initial.radioGroupActive.valid -or
        [string]$initial.radioGroupActive.targetId -ne 'y901-a11y-update-channel_u23_opt0' -or
        [string]$initial.radioGroupActive.label -ne '稳定版') {
        return ("RadioGroup 活动后代初始状态不对：" +
            "$($initial.radioGroupActive | ConvertTo-Json -Depth 5 -Compress)")
    }

    $axInitial = @($Probe.axToggles)
    if ($axInitial.Count -ne 5 -or
        [int]$Probe.axRoleCounts.checkbox -ne 1 -or
        [int]$Probe.axRoleCounts.switch -ne 1 -or
        [int]$Probe.axRoleCounts.radio -ne 3) {
        return ("Chrome AX 切换控件数应为 checkbox=1 switch=1 radio=3，实际 " +
            "DOM=$($axInitial.Count) checkbox=$([int]$Probe.axRoleCounts.checkbox) " +
            "switch=$([int]$Probe.axRoleCounts.switch) radio=$([int]$Probe.axRoleCounts.radio)")
    }
    $axCheckbox = $axInitial | Where-Object { $_.name -eq '启用同步' } | Select-Object -First 1
    $axSwitch = $axInitial | Where-Object { $_.name -eq '自动保存' } | Select-Object -First 1
    $axRadioStable = $axInitial | Where-Object { $_.name -eq '稳定版' } | Select-Object -First 1
    $axRadioDaily = $axInitial | Where-Object { $_.name -eq '每日构建' } | Select-Object -First 1
    if (-not $axCheckbox -or [string]$axCheckbox.role -ne 'checkbox' -or
        [string]$axCheckbox.checked -ne 'false' -or
        -not $axSwitch -or [string]$axSwitch.role -ne 'switch' -or
        [string]$axSwitch.checked -ne 'false' -or
        -not $axRadioStable -or [string]$axRadioStable.role -ne 'radio' -or
        [string]$axRadioStable.checked -ne 'true' -or
        -not $axRadioDaily -or [string]$axRadioDaily.checked -ne 'false') {
        return ("Chrome AX 切换控件初始状态不对：" +
            "$($axInitial | ConvertTo-Json -Depth 5 -Compress)")
    }

    $checkboxStep = $steps[1]
    if ([string]$checkboxStep.activeId -ne 'y901-ime' -or
        @($checkboxStep.focusedIds).Count -ne 1 -or
        [string]@($checkboxStep.focusedIds)[0] -ne 'sync-check' -or
        [string]$checkboxStep.proxy.proxyId -ne 'sync-check' -or
        [string]$checkboxStep.proxy.label -ne '启用同步' -or
        [string]$checkboxStep.checkbox.checked -ne 'true') {
        return ("Checkbox 默认激活后的焦点/状态不对：" +
            "$($checkboxStep | ConvertTo-Json -Depth 6 -Compress)")
    }
    $checkboxText = [string]$checkboxStep.proxy.description
    if ($checkboxText -notmatch [regex]::Escape('复选框') -or
        $checkboxText -notmatch [regex]::Escape('已勾选') -or
        $checkboxText -match [regex]::Escape('当前值') -or
        $checkboxText -match 'true') {
        return "Checkbox 焦点代理描述不对：'$checkboxText'"
    }
    $axCheckboxOn = @($checkboxStep.axToggles |
        Where-Object { $_.name -eq '启用同步' }) | Select-Object -First 1
    if (-not $axCheckboxOn -or [string]$axCheckboxOn.checked -ne 'true') {
        return "Checkbox 的 Chrome AX checked 未同步为 true"
    }

    $switchStep = $steps[2]
    if (@($switchStep.focusedIds).Count -ne 1 -or
        [string]@($switchStep.focusedIds)[0] -ne 'auto-save-switch' -or
        [string]$switchStep.proxy.proxyId -ne 'auto-save-switch' -or
        [string]$switchStep.proxy.label -ne '自动保存' -or
        [string]$switchStep.switch.checked -ne 'true') {
        return ("Switch 默认激活后的焦点/状态不对：" +
            "$($switchStep | ConvertTo-Json -Depth 6 -Compress)")
    }
    $switchText = [string]$switchStep.proxy.description
    if ($switchText -notmatch [regex]::Escape('开关') -or
        $switchText -notmatch [regex]::Escape('已打开') -or
        $switchText -match [regex]::Escape('当前值') -or
        $switchText -match 'on') {
        return "Switch 焦点代理描述不对：'$switchText'"
    }
    $axSwitchOn = @($switchStep.axToggles |
        Where-Object { $_.name -eq '自动保存' }) | Select-Object -First 1
    if (-not $axSwitchOn -or [string]$axSwitchOn.checked -ne 'true') {
        return "Switch 的 Chrome AX checked 未同步为 true"
    }

    $radioStep = $steps[3]
    $radioAfter = @($radioStep.radios)
    if (@($radioStep.focusedIds).Count -ne 1 -or
        [string]@($radioStep.focusedIds)[0] -ne 'update-channel' -or
        [string]$radioStep.proxy.proxyId -ne 'update-channel' -or
        [string]$radioStep.proxy.label -ne '更新通道' -or
        -not [bool]$radioStep.radioGroupActive.valid -or
        [string]$radioStep.radioGroupActive.targetId -ne 'y901-a11y-update-channel_u23_opt2' -or
        [string]$radioStep.radioGroupActive.label -ne '每日构建' -or
        $radioAfter.Count -ne 3 -or
        [string]$radioAfter[0].checked -ne 'false' -or
        [string]$radioAfter[2].checked -ne 'true') {
        return ("RadioGroup 选中后的焦点/活动后代/状态不对：" +
            "$($radioStep | ConvertTo-Json -Depth 6 -Compress)")
    }
    $radioText = [string]$radioStep.proxy.description
    if ($radioText -notmatch [regex]::Escape('单选按钮组') -or
        $radioText -notmatch [regex]::Escape('当前单选按钮：每日构建')) {
        return "RadioGroup 焦点代理描述不对：'$radioText'"
    }
    $axRadioAfter = @($radioStep.axToggles |
        Where-Object { $_.role -eq 'radio' })
    $axDailyAfter = $axRadioAfter | Where-Object { $_.name -eq '每日构建' } | Select-Object -First 1
    $axStableAfter = $axRadioAfter | Where-Object { $_.name -eq '稳定版' } | Select-Object -First 1
    if (-not $axDailyAfter -or [string]$axDailyAfter.checked -ne 'true' -or
        -not $axStableAfter -or [string]$axStableAfter.checked -ne 'false') {
        return "RadioGroup 的 Chrome AX radio checked 未同步"
    }
    return ''
}

function Test-A11yCompositeFocusProbe {
    param([Parameter(Mandatory)]$Probe)

    $steps = @($Probe.steps)
    $keys = @(
        'initial',
        'tab -> 活动',
        'tree -> lib.rs',
        'list -> 生成报告',
        'table cell -> 成功',
        'table header -> ascending',
        'accordion -> 高级',
        'disabled no-op'
    )
    if ($steps.Count -ne $keys.Count) {
        return "复合控件归焦步骤数应为 $($keys.Count)，实际 $($steps.Count)"
    }
    for ($i = 0; $i -lt $keys.Count; $i++) {
        if ([string]$steps[$i].key -ne $keys[$i]) {
            return ("复合控件归焦第 $($i + 1) 步应为 $($keys[$i])，" +
                "实际 $([string]$steps[$i].key)")
        }
    }

    $initial = $steps[0]
    if ([int]$Probe.axRoleCounts.table -ne 1 -or
        [string]$initial.tableHeader.sort -ne 'none' -or
        [string]$initial.accordionHeader0.expanded -ne 'true' -or
        [string]$initial.accordionHeader1.expanded -ne 'false' -or
        [string]$initial.accordionHeader2.expanded -ne 'false' -or
        [string]$initial.accordionHeader2.disabled -ne 'true' -or
        [string]$initial.tableCell.role -ne 'cell' -or
        [string]$initial.tableHeader.role -ne 'columnheader' -or
        [string]$initial.accordionHeader1.role -ne 'button') {
        return ("复合控件初始语义不对：" +
            "$($initial | ConvertTo-Json -Depth 8 -Compress)")
    }
    $clicked = $Probe.clicked
    if ([string]$clicked.tab.role -ne 'tab' -or
        [string]$clicked.tree.role -ne 'treeitem' -or
        [string]$clicked.list.role -ne 'listitem' -or
        [string]$clicked.cell.role -ne 'cell' -or
        [string]$clicked.header.role -ne 'columnheader' -or
        [string]$clicked.accordion.role -ne 'button' -or
        [string]$clicked.disabled.role -ne 'button' -or
        [string]$clicked.disabled.disabled -ne 'true') {
        return ("复合控件虚拟节点角色/禁用态不对：" +
            "$($clicked | ConvertTo-Json -Depth 5 -Compress)")
    }

    $checks = @(
        [pscustomobject]@{
            Step = 1
            Control = 'views'
            Field = 'tabs'
            Active = 'views#tab1'
            ProxyId = 'views'
            ProxyLabel = '工作区视图'
            Description = '当前标签页：活动'
            AxProperty = 'tabs'
            AxName = '活动'
            AxRole = 'tab'
        },
        [pscustomobject]@{
            Step = 2
            Control = 'files'
            Field = 'tree'
            Active = 'files#i2'
            ProxyId = 'files'
            ProxyLabel = '项目文件'
            Description = '当前树节点：lib.rs'
            AxProperty = 'tree'
            AxName = 'lib.rs'
            AxRole = 'treeitem'
        },
        [pscustomobject]@{
            Step = 3
            Control = 'tasks'
            Field = 'list'
            Active = 'tasks#item2'
            ProxyId = 'tasks'
            ProxyLabel = '最近任务'
            Description = '当前列表项：生成报告'
            AxProperty = 'list'
            AxName = '生成报告'
            AxRole = 'listitem'
        },
        [pscustomobject]@{
            Step = 4
            Control = 'data-table'
            Field = 'table'
            Active = 'data-table#r1c1'
            ProxyId = 'data-table'
            ProxyLabel = '任务表格'
            Description = '当前单元格：成功'
            AxProperty = 'table'
            AxName = '成功'
            AxRole = 'cell'
        },
        [pscustomobject]@{
            Step = 5
            Control = 'data-table'
            Field = 'table'
            Active = 'data-table#r1c0'
            ProxyId = 'data-table'
            ProxyLabel = '任务表格'
            Description = '当前单元格：构建'
            AxProperty = 'table'
            AxName = '构建'
            AxRole = 'cell'
        },
        [pscustomobject]@{
            Step = 6
            Control = 'sections'
            Field = 'accordion'
            Active = 'sections#header1'
            ProxyId = 'sections'
            ProxyLabel = '帮助分组'
            Description = '当前按钮：高级'
            AxProperty = 'accordion'
            AxName = '高级'
            AxRole = 'button'
        }
    )
    foreach ($want in $checks) {
        $step = $steps[$want.Step]
        $control = $step.($want.Field)
        $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
        if ([string]$step.activeId -ne 'y901-ime' -or
            [int]$step.focusedCount -ne 1 -or
            $focusedIds.Count -ne 1 -or
            $focusedIds[0] -ne $want.Control -or
            -not [bool]$control.focused) {
            return ("复合控件第 $($want.Step) 步真实/镜像焦点不对：" +
                "active=$([string]$step.activeId) mirror=$($focusedIds -join ',') " +
                "controlFocused=$([bool]$control.focused)")
        }
        if ([string]$control.activeTargetId -ne $want.Active -or
            [string]$control.activeTargetRole -ne $want.AxRole -or
            [string]$control.activeTargetLabel -ne $want.AxName) {
            return ("复合控件第 $($want.Step) 步活动后代不对：" +
                "$([string]$control.activeTargetId)/" +
                "$([string]$control.activeTargetRole)/" +
                "$([string]$control.activeTargetLabel)")
        }
        if ([string]$step.proxy.proxyId -ne $want.ProxyId -or
            [string]$step.proxy.label -ne $want.ProxyLabel -or
            [string]$step.proxy.description -notmatch
                [regex]::Escape($want.Description)) {
            return ("复合控件第 $($want.Step) 步焦点代理不对：" +
                "$([string]$step.proxy.proxyId)/$([string]$step.proxy.label)/" +
                "'$([string]$step.proxy.description)'")
        }
        $axActive = $step.ax.($want.AxProperty)
        $related = @($axActive.relatedNodes)
        if ($related.Count -ne 1 -or
            [string]$related[0].name -ne $want.AxName -or
            [string]$related[0].role -ne $want.AxRole) {
            return ("复合控件第 $($want.Step) 步 Chrome AX 活动后代不对：" +
                "$(@($related | ForEach-Object { [string]$_.name }) -join ',')/" +
                "$(@($related | ForEach-Object { [string]$_.role }) -join ',')")
        }
        if ([string]$step.ax.focus.role -ne 'textbox' -or
            [string]$step.ax.focus.name -ne $want.ProxyLabel) {
            return ("复合控件第 $($want.Step) 步 Chrome AX 焦点代理不对：" +
                "$([string]$step.ax.focus.role)/$([string]$step.ax.focus.name)")
        }
    }

    if ([string]$steps[1].tab1.selected -ne 'true' -or
        [string]$steps[2].treeItem2.selected -ne 'true' -or
        [string]$steps[3].listItem2.selected -ne 'true') {
        return "虚拟页签/树项/列表项的 aria-selected 未同步"
    }
    if ([string]$steps[4].tableHeader.sort -ne 'none' -or
        [string]$steps[5].tableHeader.sort -ne 'ascending') {
        return ("Table 排序状态不对：cell='$([string]$steps[4].tableHeader.sort)' " +
            "header='$([string]$steps[5].tableHeader.sort)'")
    }
    if ([string]$steps[6].accordionHeader0.expanded -ne 'false' -or
        [string]$steps[6].accordionHeader1.expanded -ne 'true' -or
        [string]$steps[6].proxy.description -notmatch [regex]::Escape('已展开')) {
        return "Accordion 单开切换/展开态播报未同步"
    }

    $disabled = $steps[7]
    $disabledFocus = @($disabled.focusedIds | ForEach-Object { [string]$_ })
    if ([string]$disabled.activeId -ne 'y901-ime' -or
        $disabledFocus.Count -ne 1 -or
        $disabledFocus[0] -ne 'views' -or
        [string]$disabled.accordion.activeTargetId -ne 'sections#header1' -or
        [bool]$disabled.accordion.focused -or
        [string]$disabled.accordionHeader2.expanded -ne 'false' -or
        [string]$disabled.proxy.proxyId -ne 'views') {
        return ("禁用手风琴头部激活后不应改焦点/活动项/展开态：" +
            "$($disabled | ConvertTo-Json -Depth 8 -Compress)")
    }
    return ''
}

function Test-A11yDatePickerProbe {
    param([Parameter(Mandatory)]$Probe)

    $steps = @($Probe.steps)
    $keys = @(
        'initial',
        'open',
        'next month button -> 2027-01-13',
        'previous month button -> 2026-12-13',
        'right -> 14',
        'page down -> 2027-01-14',
        'disabled day no-op',
        'page up -> 2026-12-14',
        'select -> 2026-12-20',
        'collapse -> DatePicker',
        'locked no-op'
    )
    if ($steps.Count -ne $keys.Count) {
        return "DatePicker 步骤数应为 $($keys.Count)，实际 $($steps.Count)"
    }
    for ($i = 0; $i -lt $keys.Count; $i++) {
        if ([string]$steps[$i].key -ne $keys[$i]) {
            return ("DatePicker 第 $($i + 1) 步应为 $($keys[$i])，" +
                "实际 $([string]$steps[$i].key)")
        }
    }

    $initial = $steps[0]
    if ([int]$Probe.axRoleCounts.grid -ne 0 -or
        [int]$initial.focusedCount -ne 0 -or
        [string]$initial.due.role -ne 'combobox' -or
        [string]$initial.due.label -ne '截止日期' -or
        [string]$initial.due.value -ne '2026-12-13' -or
        [string]$initial.due.expanded -ne 'false' -or
        [string]$initial.due.hasPopup -ne 'grid' -or
        [string]$initial.due.controls -ne '' -or
        [string]$initial.due.actions -notmatch 'select' -or
        [string]$initial.due.actions -notmatch 'expand' -or
        [string]$initial.due.actions -notmatch 'collapse' -or
        [string]$initial.locked.role -ne 'combobox' -or
        [string]$initial.locked.label -ne '锁定日期' -or
        [string]$initial.locked.value -ne '2026-12-13' -or
        [string]$initial.locked.expanded -ne 'false' -or
        [string]$initial.locked.disabled -ne 'true' -or
        [string]$initial.locked.hasPopup -ne 'grid' -or
        [string]$initial.locked.controls -ne '' -or
        $null -ne $initial.calendar -or
        [int]$initial.gridCount -ne 0 -or
        [string]$initial.axDue.role -ne 'combobox' -or
        [string]$initial.axDue.name -ne '截止日期' -or
        [string]$initial.axDue.expanded -ne 'false' -or
        [string]$initial.axDue.hasPopup -ne 'grid' -or
        [string]$initial.axLocked.disabled -ne 'true' -or
        $null -ne $initial.axGrid) {
        return ("DatePicker 初始折叠态/禁用态不对：" +
            "$($initial | ConvertTo-Json -Depth 8 -Compress)")
    }
    $clicked = $Probe.clicked
    if ([string]$clicked.due.role -ne 'combobox' -or
        [string]$clicked.due.label -ne '截止日期' -or
        [string]$clicked.locked.role -ne 'combobox' -or
        [string]$clicked.locked.label -ne '锁定日期' -or
        [string]$clicked.locked.disabled -ne 'true' -or
        [string]$clicked.nextMonth.role -ne 'button' -or
        [string]$clicked.nextMonth.label -ne '下个月' -or
        [string]$clicked.prevMonth.role -ne 'button' -or
        [string]$clicked.prevMonth.label -ne '上个月' -or
        [string]$clicked.disabledDay.role -ne 'gridcell' -or
        [string]$clicked.disabledDay.disabled -ne 'true' -or
        [string]$clicked.select.role -ne 'gridcell' -or
        [string]$clicked.select.disabled -ne '') {
        return ("DatePicker 虚拟节点角色/禁用态不对：" +
            "$($clicked | ConvertTo-Json -Depth 6 -Compress)")
    }

    $open = $steps[1]
    $openFocus = @($open.focusedIds | ForEach-Object { [string]$_ })
    if ([string]$open.due.expanded -ne 'true' -or
        [string]$open.due.hasPopup -ne 'grid' -or
        [string]$open.due.controls -ne [string]$open.calendar.domId -or
        [int]$open.gridCount -ne 1 -or
        [string]$open.calendar.role -ne 'grid' -or
        [string]$open.calendar.label -notlike '截止日期*' -or
        [string]$open.calendarActive.dataId -ne 'due-calendar#day-2026-12-13' -or
        [string]$open.calendarActive.role -ne 'gridcell' -or
        $openFocus.Count -ne 1 -or
        $openFocus[0] -ne 'due-calendar' -or
        [string]$open.proxy.proxyId -ne 'due-calendar' -or
        [string]$open.proxy.description -notmatch [regex]::Escape('网格') -or
        [string]$open.proxy.description -notmatch
            [regex]::Escape('当前单元格：2026-12-13') -or
        [string]$open.axDue.expanded -ne 'true' -or
        [string]$open.axDue.hasPopup -ne 'grid' -or
        [string]$open.axGrid.role -ne 'grid' -or
        [string]$open.axGridActive.role -ne 'gridcell' -or
        [string]$open.axGridActive.name -ne '2026-12-13' -or
        [string]$open.prev.role -ne 'button' -or
        [string]$open.prev.label -ne '上个月' -or
        [string]$open.prev.actions -notmatch 'click' -or
        [string]$open.next.role -ne 'button' -or
        [string]$open.next.label -ne '下个月' -or
        [string]$open.next.actions -notmatch 'click' -or
        [string]$open.axPrev.role -ne 'button' -or
        [string]$open.axPrev.name -ne '上个月' -or
        [string]$open.axNext.role -ne 'button' -or
        [string]$open.axNext.name -ne '下个月') {
        return ("DatePicker 展开后日历/焦点/活动格不对：" +
            "$($open | ConvertTo-Json -Depth 8 -Compress)")
    }

    $navMoves = @(
        [pscustomobject]@{
            Step = 2
            Date = '2027-01-13'
            Month = '2027年01月'
        },
        [pscustomobject]@{
            Step = 3
            Date = '2026-12-13'
            Month = '2026年12月'
        }
    )
    foreach ($want in $navMoves) {
        $step = $steps[$want.Step]
        $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
        if ([string]$step.calendar.label -notlike "*$($want.Month)*" -or
            [string]$step.calendarActive.dataId -ne
                "due-calendar#day-$($want.Date)" -or
            [string]$step.due.value -ne '2026-12-13' -or
            [string]$step.due.expanded -ne 'true' -or
            [int]$step.gridCount -ne 1 -or
            [string]$step.proxy.description -notmatch
                [regex]::Escape("当前单元格：$($want.Date)") -or
            [string]$step.axGridActive.name -ne $want.Date -or
            $focusedIds.Count -ne 1 -or
            $focusedIds[0] -ne 'due-calendar') {
            return ("DatePicker 第 $($want.Step) 步月份按钮行为不对：" +
                "$($step | ConvertTo-Json -Depth 8 -Compress)")
        }
    }

    $moves = @(
        [pscustomobject]@{
            Step = 4
            Date = '2026-12-14'
            Month = '2026年12月'
        },
        [pscustomobject]@{
            Step = 5
            Date = '2027-01-14'
            Month = '2027年01月'
        },
        [pscustomobject]@{
            Step = 7
            Date = '2026-12-14'
            Month = '2026年12月'
        }
    )
    foreach ($want in $moves) {
        $step = $steps[$want.Step]
        $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
        if ([string]$step.calendar.label -notlike "*$($want.Month)*" -or
            [string]$step.calendarActive.dataId -ne
                "due-calendar#day-$($want.Date)" -or
            [string]$step.proxy.description -notmatch
                [regex]::Escape("当前单元格：$($want.Date)") -or
            [string]$step.axGridActive.name -ne $want.Date -or
            $focusedIds.Count -ne 1 -or
            $focusedIds[0] -ne 'due-calendar') {
            return ("DatePicker 第 $($want.Step) 步日期移动不对：" +
                "$($step | ConvertTo-Json -Depth 8 -Compress)")
        }
    }

    $disabledDay = $steps[6]
    $disabledFocus = @($disabledDay.focusedIds | ForEach-Object { [string]$_ })
    if ([string]$disabledDay.due.expanded -ne 'true' -or
        [string]$disabledDay.due.value -ne '2026-12-13' -or
        [int]$disabledDay.gridCount -ne 1 -or
        [string]$disabledDay.calendarActive.dataId -ne
            'due-calendar#day-2027-01-14' -or
        $disabledFocus.Count -ne 1 -or
        $disabledFocus[0] -ne 'due-calendar') {
        return ("DatePicker 越界日期格破坏了展开态/当前值/焦点：" +
            "$($disabledDay | ConvertTo-Json -Depth 8 -Compress)")
    }

    $selected = $steps[8]
    $selectedFocus = @($selected.focusedIds | ForEach-Object { [string]$_ })
    if ([int]$selected.gridCount -ne 0 -or
        $null -ne $selected.calendar -or
        [string]$selected.due.expanded -ne 'false' -or
        [string]$selected.due.value -ne '2026-12-20' -or
        [string]$selected.due.controls -ne '' -or
        $selectedFocus.Count -ne 1 -or
        $selectedFocus[0] -ne 'due' -or
        [string]$selected.proxy.proxyId -ne 'due' -or
        [string]$selected.proxy.description -notmatch
            [regex]::Escape('当前值：2026-12-20') -or
        [string]$selected.axDue.expanded -ne 'false' -or
        $null -ne $selected.axGrid) {
        return ("DatePicker 选择日期后没有关闭弹层/归还焦点/同步值：" +
            "$($selected | ConvertTo-Json -Depth 8 -Compress)")
    }

    $collapsed = $steps[9]
    $collapsedFocus = @($collapsed.focusedIds | ForEach-Object { [string]$_ })
    if ([int]$collapsed.gridCount -ne 0 -or
        $null -ne $collapsed.calendar -or
        [string]$collapsed.due.expanded -ne 'false' -or
        [string]$collapsed.due.value -ne '2026-12-20' -or
        [string]$collapsed.due.controls -ne '' -or
        $collapsedFocus.Count -ne 1 -or
        $collapsedFocus[0] -ne 'due' -or
        [string]$collapsed.proxy.proxyId -ne 'due' -or
        [string]$collapsed.axDue.expanded -ne 'false' -or
        $null -ne $collapsed.axGrid) {
        return ("DatePicker 再次默认激活没有收起日历并归还焦点：" +
            "$($collapsed | ConvertTo-Json -Depth 8 -Compress)")
    }

    $locked = $steps[10]
    $lockedFocus = @($locked.focusedIds | ForEach-Object { [string]$_ })
    if ([int]$locked.gridCount -ne 0 -or
        $null -ne $locked.calendar -or
        [string]$locked.locked.role -ne 'combobox' -or
        [string]$locked.locked.label -ne '锁定日期' -or
        [string]$locked.locked.value -ne '2026-12-13' -or
        [string]$locked.locked.expanded -ne 'false' -or
        [string]$locked.locked.disabled -ne 'true' -or
        [string]$locked.due.value -ne '2026-12-20' -or
        $lockedFocus.Count -ne 1 -or
        $lockedFocus[0] -ne 'due' -or
        [string]$locked.proxy.proxyId -ne 'due') {
        return ("禁用 DatePicker 打开了弹层或改变了焦点/当前值：" +
            "$($locked | ConvertTo-Json -Depth 8 -Compress)")
    }
    return ''
}

function Get-WebGlRendererCheck {
    param(
        [Parameter(Mandatory)][object]$Probe,
        [Parameter(Mandatory)][string]$Label,
        [Parameter(Mandatory)][bool]$AllowSoftware
    )
    $vendor = [string]$Probe.gpuUnmaskedVendor
    $renderer = [string]$Probe.gpuUnmaskedRenderer
    if (-not [bool]$Probe.gpuDebugRendererInfo -or
        [string]::IsNullOrWhiteSpace($vendor) -or
        [string]::IsNullOrWhiteSpace($renderer)) {
        return [pscustomobject]@{
            Ok = $false
            Software = $false
            Vendor = $vendor
            Renderer = $renderer
            Message = ("$Label 无法读取 WEBGL_debug_renderer_info 的 " +
                "UNMASKED_VENDOR/RENDERER，不能证明是硬件 WebGL")
        }
    }

    $softwarePattern =
        '(?i)swiftshader|llvmpipe|softpipe|lavapipe|software rasterizer|' +
        'basic render driver|microsoft basic render|warp'
    $software = $vendor -match $softwarePattern -or $renderer -match $softwarePattern
    if ($software -and -not $AllowSoftware) {
        return [pscustomobject]@{
            Ok = $false
            Software = $true
            Vendor = $vendor
            Renderer = $renderer
            Message = ("$Label 的 UNMASKED_RENDERER_WEBGL 是软件渲染：" +
                "$vendor / $renderer。默认拒绝；仅功能排障可显式使用 " +
                "-AllowSoftwareWebgl 或 Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL=1")
        }
    }
    $hardwarePattern =
        '(?i)nvidia|geforce|quadro|amd|radeon|intel|arc graphics|' +
        'apple|metal renderer|qualcomm|adreno|arm|mali|powervr|imagination|' +
        'videocore|vivante'
    $knownHardware =
        -not $software -and
        ($vendor -match $hardwarePattern -or $renderer -match $hardwarePattern)
    if (-not $knownHardware -and -not $AllowSoftware) {
        return [pscustomobject]@{
            Ok = $false
            Software = $software
            Vendor = $vendor
            Renderer = $renderer
            Message = ("$Label 的 UNMASKED_RENDERER_WEBGL 未匹配已知 GPU 厂商：" +
                "$vendor / $renderer。默认拒绝；仅功能排障可显式使用 " +
                "-AllowSoftwareWebgl 或 Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL=1")
        }
    }
    [pscustomobject]@{
        Ok = $true
        Software = -not $knownHardware
        Vendor = $vendor
        Renderer = $renderer
        Message = "$vendor / $renderer"
    }
}

function Get-ExpectedSelectionDirection {
    param(
        [Parameter(Mandatory)][int]$Anchor,
        [Parameter(Mandatory)][int]$Cursor
    )
    if ($Cursor -lt $Anchor) { return 'backward' }
    if ($Cursor -gt $Anchor) { return 'forward' }
    return 'none'
}

function Test-SelectionDirectionMatch {
    param(
        [Parameter(Mandatory)][int]$Anchor,
        [Parameter(Mandatory)][int]$Cursor,
        [Parameter(Mandatory)][string]$Direction
    )
    if ($Anchor -eq $Cursor) { return $true }
    return $Direction -eq (Get-ExpectedSelectionDirection -Anchor $Anchor -Cursor $Cursor)
}

$fail = 0
$webglSkipReason = ''
$fullscreenSkipReason = ''
$clipboardPermissionSkipReason = ''
$nonReleaseReasons = @()
$dom = $null
$m = $null
try {
    # ---- 1) 主页面：真的画了吗 ----
    $prof1 = Join-Path $root 'target\chrome-prof-shot'
    Remove-Item $prof1 -Recurse -Force -ErrorAction SilentlyContinue
    $shot = Join-Path $root 'target\web-smoke.png'
    Remove-Item $shot -Force -ErrorAction SilentlyContinue
    Write-Output '==> 截图主页面（800x600, dpr=1）'
    Invoke-Chrome -Url "http://127.0.0.1:$port/index.html" -Shot $shot -Profile $prof1 | Out-Null
    if (-not (Test-Path $shot)) { Write-Output '[web-smoke] FAIL: Chrome 没产出截图'; $fail++ }
    else {
        & $py 'scripts\png-stats.py' $shot
        if ($LASTEXITCODE -ne 0) { Write-Output '[web-smoke] FAIL: 画面是空白的'; $fail++ }
    }

    # ---- 2) DPI + 元素尺寸：400x300 -> 800x600，改成 320x200 -> 640x400 ----
    Write-Output '==> smoke.html dpr=2（断言 HiDPI 与 ResizeObserver）'
    $smokeUrl = "http://127.0.0.1:$port/smoke.html"
    try {
        $probe = Invoke-CdpProbe -Name 'dpi' -Url $smokeUrl -UrlFragment 'smoke.html' -Scale '2' -TimeoutMs 30000
        if ($probe.timedOut) {
            Write-Output '[web-smoke] WARN: DPI / resize 首轮等待超时，重开浏览器复测一次'
            $probe = Invoke-CdpProbe -Name 'dpi-retry' -Url $smokeUrl -UrlFragment 'smoke.html' -Scale '2' -TimeoutMs 30000
        }
        $dom = "<title>$([string]$probe.title)</title>"
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    if ($null -ne $dom) {
        $m = [regex]::Match($dom, 'SMOKE OK W=(\d+) H=(\d+) DPR=([\d.]+) CLIP=([^<\s]+) RW=(\d+) RH=(\d+) RESIZE=(OK|TIMEOUT)')
    }
    if ($null -eq $dom) {
        # 上面已经记录失败。
    } elseif (-not $m.Success) {
        $bad = [regex]::Match($dom, 'SMOKE FAIL ([^<]*)')
        $why = if ($bad.Success) { $bad.Groups[1].Value } else { '未找到 SMOKE 标记（wasm 未启动？）' }
        $observed = "title='$([string]$probe.title)' canvas=$($probe.width)x$($probe.height) " +
            "dpr=$($probe.dpr) timedOut=$($probe.timedOut)"
        Write-Output "[web-smoke] FAIL: DPI / resize 检查拿不到尺寸 —— $why；$observed"
        $fail++
    } else {
        $cw = [int]$m.Groups[1].Value
        $chh = [int]$m.Groups[2].Value
        $dpr = [double]$m.Groups[3].Value
        $rw = [int]$m.Groups[5].Value
        $rh = [int]$m.Groups[6].Value
        $resize = $m.Groups[7].Value
        Write-Output "[web-smoke] 实测 canvas=${cw}x${chh} dpr=$dpr（CSS 400x300）"
        if ($dpr -lt 1.5) { Write-Output "[web-smoke] FAIL: --force-device-scale-factor=2 未生效（dpr=$dpr）"; $fail++ }
        elseif ($cw -ne 800 -or $chh -ne 600) {
            Write-Output "[web-smoke] FAIL: 背存储应为 800x600（= CSS × dpr），实际 ${cw}x${chh}"
            $fail++
        }
        Write-Output "[web-smoke] resize 后 canvas=${rw}x${rh} RESIZE=$resize（CSS 320x200）"
        if ($resize -ne 'OK' -or $rw -ne 640 -or $rh -ne 400) {
            Write-Output "[web-smoke] FAIL: ResizeObserver 应把背存储更新为 640x400，实际 ${rw}x${rh} ($resize)"
            $fail++
        }
        # 剪贴板链路：页面合成 paste 事件 -> Rust thread-local 缓存 -> 探针回读。
        # 真正的 Ctrl+V 走同一条路径，区别只在事件由谁发出。
        $clip = $m.Groups[4].Value
        Write-Output "[web-smoke] 剪贴板探针 = $clip（期望 PASTED-8731）"
        if ($clip -ne 'PASTED-8731') {
            Write-Output "[web-smoke] FAIL: paste 链路没打通（探针=$clip）"
            $fail++
        }
    }

    # ---- 3) 真实交互：点击 TextInput -> 键入 Z -> Backspace -> Ctrl+C/V ----
    Write-Output '==> interaction.html（真实点击 + 键盘输入 + 删字 + Ctrl+C/V）'
    $interactionUrl = "http://127.0.0.1:$port/interaction.html"
    try {
        $probe = Invoke-CdpProbe -Name 'interaction' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'interaction'
        $focused = [bool]$probe.focused
        $initialValue = [string]$probe.initialValue
        $typedValue = [string]$probe.typedValue
        $restoredValue = [string]$probe.restoredValue
        $qTypedValue = [string]$probe.qTypedValue
        $undoQValue = [string]$probe.undoQValue
        $redoQValue = [string]$probe.redoQValue
        $backspaceQValue = [string]$probe.backspaceQValue
        $selectAllReplaceValue = [string]$probe.selectAllReplaceValue
        $selectAllReplaceUndoValue = [string]$probe.selectAllReplaceUndoValue
        $wordDeleteLeftValue = [string]$probe.wordDeleteLeftValue
        $wordDeleteRightValue = [string]$probe.wordDeleteRightValue
        $cutValue = [string]$probe.cutValue
        $cutClipboardValue = [string]$probe.cutClipboardValue
        $pasteAfterCutValue = [string]$probe.pasteAfterCutValue
        $batchPasteValue = [string]$probe.batchPasteValue
        $batchPasteUndoValue = [string]$probe.batchPasteUndoValue
        $batchPasteRedoValue = [string]$probe.batchPasteRedoValue
        $batchCopyClipboard = [string]$probe.batchCopyClipboard
        $batchCopyUndoValue = [string]$probe.batchCopyUndoValue
        $clipboardOut = [string]$probe.clipboardOut
        $externalPasted = [string]$probe.externalPasted
        $clipboardIn = [string]$probe.clipboardIn
        $clipboardMarker = [string]$probe.marker
        $metaClipboard = [string]$probe.metaClipboard
        $spaceLastCommand = [string]$probe.spaceLastCommand
        Write-Output ("[web-smoke] 交互实测 focused=$focused initial=$initialValue " +
            "typed=$typedValue restored=$restoredValue")
        Write-Output ("[web-smoke] 文本编辑链路 Q=$qTypedValue " +
            "undoQ=$undoQValue redoQ=$redoQValue backspace=$backspaceQValue " +
            "replace=$selectAllReplaceValue undoReplace=$selectAllReplaceUndoValue " +
            "wordDeleteLeft='$wordDeleteLeftValue' " +
            "wordDeleteRight='$wordDeleteRightValue' " +
            "cut='$cutValue' cutClipboard=$cutClipboardValue " +
            "pasteAfterCut=$pasteAfterCutValue")
        Write-Output ("[web-smoke] 同帧批处理 paste=$batchPasteValue " +
            "undoPaste=$batchPasteUndoValue redoPaste=$batchPasteRedoValue " +
            "copyClipboard=$batchCopyClipboard undoCopy=$batchCopyUndoValue")
        Write-Output ("[web-smoke] 真实 Ctrl+C/V 实测 copied=$clipboardOut " +
            "external=$externalPasted clipboardIn=$clipboardIn")
        Write-Output ("[web-smoke] Meta/Space 实测 meta=$metaClipboard " +
            "space=$spaceLastCommand")
        if (-not $focused) {
            Write-Output '[web-smoke] FAIL: 点击后 TextInput 没有获得焦点'
            $fail++
        } elseif ($initialValue -ne 'admin') {
            Write-Output "[web-smoke] FAIL: TextInput 初始值应为 admin，实际 $initialValue"
            $fail++
        } elseif ($typedValue -ne 'adminZ') {
            Write-Output "[web-smoke] FAIL: 键入 Z 后应为 adminZ，实际 $typedValue"
            $fail++
        } elseif ($restoredValue -ne 'admin') {
            Write-Output "[web-smoke] FAIL: Backspace 后应恢复 admin，实际 $restoredValue"
            $fail++
        } elseif ($null -eq $probe.qTypedValue -or $qTypedValue -ne 'adminQ') {
            Write-Output "[web-smoke] FAIL: 键入 Q 后应为 adminQ，实际 $qTypedValue"
            $fail++
        } elseif ($null -eq $probe.undoQValue -or $undoQValue -ne 'admin') {
            Write-Output "[web-smoke] FAIL: Ctrl+Z 后应精确回到 admin，实际 $undoQValue"
            $fail++
        } elseif ($null -eq $probe.redoQValue -or $redoQValue -ne 'adminQ') {
            Write-Output "[web-smoke] FAIL: Ctrl+Y 后应精确回到 adminQ，实际 $redoQValue"
            $fail++
        } elseif ($null -eq $probe.backspaceQValue -or $backspaceQValue -ne 'admin') {
            Write-Output "[web-smoke] FAIL: 重做后 Backspace 应回到 admin，实际 $backspaceQValue"
            $fail++
        } elseif ($null -eq $probe.selectAllReplaceValue -or
            $selectAllReplaceValue -ne 'K') {
            Write-Output "[web-smoke] FAIL: Ctrl+A 后键入 K 应精确为 K，实际 $selectAllReplaceValue"
            $fail++
        } elseif ($null -eq $probe.selectAllReplaceUndoValue -or
            $selectAllReplaceUndoValue -ne 'admin') {
            Write-Output "[web-smoke] FAIL: 全选替换后 Ctrl+Z 应回到 admin，实际 $selectAllReplaceUndoValue"
            $fail++
        } elseif ($null -eq $probe.wordDeleteLeftValue -or
            $wordDeleteLeftValue -ne 'alpha beta  ') {
            Write-Output "[web-smoke] FAIL: Ctrl+Backspace 应只删一次 gamma，实际 '$wordDeleteLeftValue'"
            $fail++
        } elseif ($null -eq $probe.wordDeleteRightValue -or
            $wordDeleteRightValue -ne 'beta  ') {
            Write-Output "[web-smoke] FAIL: Ctrl+Delete 应只删一次 alpha 与分隔符，实际 '$wordDeleteRightValue'"
            $fail++
        } elseif ($null -eq $probe.cutValue -or $cutValue -ne '') {
            Write-Output "[web-smoke] FAIL: Ctrl+X 后值应为空，实际 '$cutValue'"
            $fail++
        } elseif ($null -eq $probe.cutClipboardValue -or
            $cutClipboardValue -ne 'admin') {
            Write-Output "[web-smoke] FAIL: Ctrl+X 剪贴板缓存应为 admin，实际 $cutClipboardValue"
            $fail++
        } elseif ($null -eq $probe.pasteAfterCutValue -or
            $pasteAfterCutValue -ne 'admin') {
            Write-Output "[web-smoke] FAIL: Ctrl+X 后 Ctrl+V 应精确恢复 admin，实际 $pasteAfterCutValue"
            $fail++
        } elseif ($null -eq $probe.batchPasteValue -or
            $batchPasteValue -ne 'adminQRACED') {
            Write-Output "[web-smoke] FAIL: 同帧 Q+Ctrl+V 应为 adminQRACED，实际 $batchPasteValue"
            $fail++
        } elseif ($null -eq $probe.batchPasteUndoValue -or
            $batchPasteUndoValue -ne 'adminQ') {
            Write-Output "[web-smoke] FAIL: 同帧粘贴后 Ctrl+Z 应为 adminQ，实际 $batchPasteUndoValue"
            $fail++
        } elseif ($null -eq $probe.batchPasteRedoValue -or
            $batchPasteRedoValue -ne 'adminQRACED') {
            Write-Output "[web-smoke] FAIL: 同帧粘贴后 Ctrl+Y 应为 adminQRACED，实际 $batchPasteRedoValue"
            $fail++
        } elseif ($null -eq $probe.batchCopyClipboard -or
            $batchCopyClipboard -ne 'adminQ') {
            Write-Output "[web-smoke] FAIL: 同帧 Q+Ctrl+C 剪贴板应为 adminQ，实际 $batchCopyClipboard"
            $fail++
        } elseif ($null -eq $probe.batchCopyUndoValue -or
            $batchCopyUndoValue -ne 'admin') {
            Write-Output "[web-smoke] FAIL: 同帧复制后 Ctrl+Z 应为 admin，实际 $batchCopyUndoValue"
            $fail++
        } elseif ($clipboardOut -ne 'admin' -or $externalPasted -ne 'admin') {
            Write-Output ("[web-smoke] FAIL: Y901 Ctrl+C 未写入系统剪贴板" +
                "（缓存=$clipboardOut 外部粘贴=$externalPasted）")
            $fail++
        } elseif ($clipboardMarker -eq '' -or $clipboardIn -ne $clipboardMarker) {
            Write-Output "[web-smoke] FAIL: 外部 Ctrl+C 未进入 Y901（实际 $clipboardIn）"
            $fail++
        } elseif ($metaClipboard -ne $clipboardIn) {
            Write-Output ("[web-smoke] FAIL: Cmd+A / Cmd+C 未走 Y901 剪贴板路径" +
                "（期望=$clipboardIn 实际=$metaClipboard）")
            $fail++
        } elseif ($spaceLastCommand -ne 'save') {
            Write-Output "[web-smoke] FAIL: Space 没有激活保存按钮（实际命令=$spaceLastCommand）"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 3b) AltGr / Option：字符只能由 input 提交一次 ----
    Write-Output '==> interaction.html（AltGr / Option 单次提交）'
    try {
        $probe = Invoke-CdpProbe -Name 'altgr' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'altgr'
        $altInitial = [string]$probe.initial
        $altValue = [string]$probe.value
        $altInsertedValue = [string]$probe.insertedValue
        $altCursor = [int]$probe.cursor
        $altAnchor = [int]$probe.anchor
        $altLen = [int]$probe.len
        $altInitialCursor = [int]$probe.initialCursor
        $altInitialAnchor = [int]$probe.initialAnchor
        $altInitialCursorUtf16 = [int]$probe.initialCursorUtf16
        $altInitialAnchorUtf16 = [int]$probe.initialAnchorUtf16
        $altInitialProxy = $probe.initialProxy
        $altProxy = $probe.proxy
        $altKeyDownDelta = [int]$probe.keyDownDelta
        $altGraphReported = [bool]$probe.altGraphReported
        Write-Output ("[web-smoke] AltGr 实测 initial='$altInitial' value='$altValue' " +
            "cursor=$altCursor anchor=$altAnchor len=$altLen " +
            "initialSelUtf8=$altInitialCursor/$altInitialAnchor " +
            "initialSelUtf16=$altInitialCursorUtf16/$altInitialAnchorUtf16 " +
            "keyDownDelta=$altKeyDownDelta AltGraph=$altGraphReported")
        Write-Output ("[web-smoke] AltGr 代理 initial='$([string]$altInitialProxy.value)' " +
            "selection=$([int]$altInitialProxy.selectionStart)/$([int]$altInitialProxy.selectionEnd) " +
            "value='$([string]$altProxy.value)' " +
            "selection=$([int]$altProxy.selectionStart)/$([int]$altProxy.selectionEnd) " +
            "direction=$([string]$altProxy.selectionDirection)")
        if ($altInitial -ne 'admin' -or $altInsertedValue -ne 'admin@' -or
            $altValue -ne $altInsertedValue) {
            Write-Output "[web-smoke] FAIL: AltGr 字符应只插入一次（admin -> admin@，实际 '$altValue'）"
            $fail++
        } elseif ($altCursor -ne $altLen -or $altAnchor -ne $altLen) {
            Write-Output ("[web-smoke] FAIL: AltGr 插入后光标应在全文末尾" +
                "（cursor=$altCursor anchor=$altAnchor len=$altLen）")
            $fail++
        } elseif ([string]$altInitialProxy.value -ne $altInitial -or
            [int]$altInitialProxy.selectionStart -ne $altInitialCursorUtf16 -or
            [int]$altInitialProxy.selectionEnd -ne $altInitialAnchorUtf16 -or
            -not (Test-SelectionDirectionMatch -Anchor $altInitialAnchorUtf16 `
                -Cursor $altInitialCursorUtf16 `
                -Direction ([string]$altInitialProxy.selectionDirection))) {
            Write-Output ("[web-smoke] FAIL: AltGr 前隐藏代理未同步全文/选区" +
                "（proxy=$($altInitialProxy | ConvertTo-Json -Compress)）")
            $fail++
        } elseif ([string]$altProxy.value -ne $altValue -or
            [int]$altProxy.selectionStart -ne $altCursor -or
            [int]$altProxy.selectionEnd -ne $altAnchor -or
            -not (Test-SelectionDirectionMatch -Anchor $altAnchor `
                -Cursor $altCursor `
                -Direction ([string]$altProxy.selectionDirection))) {
            Write-Output ("[web-smoke] FAIL: AltGr 后隐藏代理未同步全文/选区" +
                "（proxy=$($altProxy | ConvertTo-Json -Compress)）")
            $fail++
        } elseif ($altKeyDownDelta -ne 0) {
            Write-Output "[web-smoke] FAIL: AltGr 可打印字符不应再生成 KeyDown（delta=$altKeyDownDelta）"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 4) 焦点隔离：外部 input 与 Y901 之间切换 ----
    Write-Output '==> interaction.html（页面外部输入框焦点隔离）'
    try {
        $probe = Invoke-CdpProbe -Name 'focus' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'focus'
        $externalInitial = [string]$probe.externalInitial
        $externalTyped = [string]$probe.externalTyped
        $y901Initial = [string]$probe.y901Initial
        $y901WhileExternal = [string]$probe.y901WhileExternal
        $y901Resumed = [string]$probe.y901Resumed
        $activeAfterBlurCycle = [string]$probe.activeAfterBlurCycle
        $externalFocusedAfterBlurCycle = [bool]$probe.externalFocusedAfterBlurCycle
        Write-Output ("[web-smoke] 焦点隔离 external=$externalInitial->$externalTyped " +
            "y901=$y901Initial->$y901WhileExternal->$y901Resumed")
        Write-Output ("[web-smoke] blur/focus 循环后 active=$activeAfterBlurCycle " +
            "externalFocused=$externalFocusedAfterBlurCycle")
        if ($externalInitial -ne 'outside' -or $externalTyped -ne 'outsideX') {
            Write-Output "[web-smoke] FAIL: 外部输入框应 outside->outsideX，实际 $externalInitial->$externalTyped"
            $fail++
        } elseif ($y901Initial -ne 'admin' -or $y901WhileExternal -ne 'admin') {
            Write-Output "[web-smoke] FAIL: 外部输入时 Y901 不应变化，实际 $y901Initial->$y901WhileExternal"
            $fail++
        } elseif ($y901Resumed -ne 'adminY') {
            Write-Output "[web-smoke] FAIL: 点回 Y901 后应输入 adminY，实际 $y901Resumed"
            $fail++
        } elseif ($activeAfterBlurCycle -ne 'external-in' -or
            -not $externalFocusedAfterBlurCycle) {
            Write-Output ("[web-smoke] FAIL: window blur/focus 不应抢走外部输入框焦点" +
                "（active=$activeAfterBlurCycle focused=$externalFocusedAfterBlurCycle）")
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 4b) 触摸：touchStart/Move/End 必须转成 MouseDown/Move/Up ----
    Write-Output '==> interaction.html（触摸 pointer 事件）'
    try {
        $probe = Invoke-CdpProbe -Name 'touch' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'touch'
        $touchFocus = [string]$probe.focus
        $textFocused = [bool]$probe.textFocused
        $mouseDown = [int]$probe.mouseDown
        $mouseMove = [int]$probe.mouseMove
        $mouseUp = [int]$probe.mouseUp
        $multiDown = [int]$probe.multiDown
        $multiMove = [int]$probe.multiMove
        $multiUp = [int]$probe.multiUp
        $burstCount = [int]$probe.burstCount
        $burstMove = [int]$probe.burstMove
        $cancelDown = [int]$probe.cancelDown
        $cancelMove = [int]$probe.cancelMove
        $cancelUp = [int]$probe.cancelUp
        $resumeDown = [int]$probe.resumeDown
        $resumeMove = [int]$probe.resumeMove
        $resumeUp = [int]$probe.resumeUp
        Write-Output ("[web-smoke] 触摸实测 focus=$touchFocus textFocused=$textFocused " +
            "down=$mouseDown move=$mouseMove up=$mouseUp")
        Write-Output ("[web-smoke] pointercancel 实测 delta down=$cancelDown " +
            "move=$cancelMove up=$cancelUp；恢复触摸=$resumeDown/$resumeMove/$resumeUp")
        Write-Output ("[web-smoke] 双指触摸实测 delta down=$multiDown " +
            "move=$multiMove up=$multiUp（第二根手指应被忽略）")
        Write-Output ("[web-smoke] pointermove 合并实测 burst=$burstCount " +
            "hostMoves=$burstMove")
        if ($touchFocus -ne 'user-in') {
            Write-Output "[web-smoke] FAIL: 触摸后焦点应为 user-in，实际 $touchFocus"
            $fail++
        } elseif (-not $textFocused) {
            Write-Output '[web-smoke] FAIL: 触摸后 TextInput 未报告 focused'
            $fail++
        } elseif ($mouseDown -lt 1 -or $mouseMove -lt 1 -or $mouseUp -lt 1) {
            Write-Output "[web-smoke] FAIL: 触摸没有完整转成 MouseDown/Move/Up（$mouseDown/$mouseMove/$mouseUp）"
            $fail++
        } elseif ($cancelDown -ne 1 -or $cancelUp -ne 1) {
            Write-Output ("[web-smoke] FAIL: pointercancel 应补成恰好一套 MouseDown/MouseUp" +
                "（delta=$cancelDown/$cancelMove/$cancelUp）")
            $fail++
        } elseif ($resumeDown -ne 1 -or $resumeMove -lt 1 -or $resumeUp -ne 1) {
            Write-Output ("[web-smoke] FAIL: pointercancel 后下一次触摸状态未复位" +
                "（delta=$resumeDown/$resumeMove/$resumeUp）")
            $fail++
        } elseif ($multiDown -ne 1 -or $multiUp -ne 1 -or $multiMove -lt 1) {
            Write-Output ("[web-smoke] FAIL: 双指触摸应只产生一套主指针事件" +
                "（delta=$multiDown/$multiMove/$multiUp）")
            $fail++
        } elseif ($burstCount -lt 1 -or $burstMove -ne 1) {
            Write-Output ("[web-smoke] FAIL: 高频 pointermove 未合并为 1 个" +
                "（burst=$burstCount hostMoves=$burstMove）")
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 4c) HiDPI 页模式滚轮：设备像素页高不能重复乘 dpr ----
    Write-Output '==> interaction.html（HiDPI 页模式滚轮）'
    try {
        $probe = Invoke-CdpProbe -Name 'wheel' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '2' -Mode 'wheel'
        $wheelDelta = [double]$probe.delta
        $canvasHeight = [int]$probe.canvasHeight
        $dpr = [double]$probe.dpr
        $expectedWheel = [double]$canvasHeight * 1.2
        $burstCount = [int]$probe.burstCount
        $burstWheel = [int]$probe.burstWheel
        $burstDelta = [double]$probe.burstDelta
        $expectedBurst = 1.2 * $burstCount * $dpr
        Write-Output ("[web-smoke] 滚轮实测 delta=$wheelDelta canvasH=$canvasHeight " +
            "dpr=$dpr burst=$burstCount hostWheels=$burstWheel " +
            "burstDelta=$burstDelta prevented=$([bool]$probe.defaultPrevented)")
        if ($dpr -lt 1.5 -or $canvasHeight -ne 1200) {
            Write-Output "[web-smoke] FAIL: HiDPI 画布应为 1200 设备像素高，dpr=$dpr 实际=$canvasHeight"
            $fail++
        } elseif ([math]::Abs($wheelDelta - $expectedWheel) -gt 1.0) {
            Write-Output ("[web-smoke] FAIL: 页模式滚轮应只换算一次 dpr" +
                "（期望≈$expectedWheel 实际=$wheelDelta）")
            $fail++
        } elseif (-not [bool]$probe.defaultPrevented) {
            Write-Output '[web-smoke] FAIL: 画布滚轮没有 preventDefault'
            $fail++
        }
        if ($burstCount -ne 32 -or $burstWheel -ne 1) {
            Write-Output ("[web-smoke] FAIL: 高频滚轮未合并为 1 个" +
                "（burst=$burstCount hostWheels=$burstWheel）")
            $fail++
        } elseif ([math]::Abs($burstDelta - $expectedBurst) -gt 0.5) {
            Write-Output ("[web-smoke] FAIL: 合并后的滚轮 delta 应累加" +
                "（期望≈$expectedBurst 实际=$burstDelta）")
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 5) IME：真实组字 -> 预编辑串 -> 提交 ----
    Write-Output '==> interaction.html（IME 组字与提交）'
    try {
        $probe = Invoke-CdpProbe -Name 'ime' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'ime'
        $focused = [bool]$probe.focused
        $initialText = [string]$probe.initialText
        $composingText = [string]$probe.composingText
        $preedit = [string]$probe.preedit
        $committedText = [string]$probe.committedText
        $clearedPreedit = [string]$probe.clearedPreedit
        $repeatedCommittedText = [string]$probe.repeatedCommittedText
        $initialCursor = [int]$probe.initialCursor
        $initialAnchor = [int]$probe.initialAnchor
        $initialCursorUtf16 = [int]$probe.initialCursorUtf16
        $initialAnchorUtf16 = [int]$probe.initialAnchorUtf16
        $committedCursor = [int]$probe.committedCursor
        $committedAnchor = [int]$probe.committedAnchor
        $committedCursorUtf16 = [int]$probe.committedCursorUtf16
        $committedAnchorUtf16 = [int]$probe.committedAnchorUtf16
        $repeatedCursor = [int]$probe.repeatedCursor
        $repeatedAnchor = [int]$probe.repeatedAnchor
        $repeatedCursorUtf16 = [int]$probe.repeatedCursorUtf16
        $repeatedAnchorUtf16 = [int]$probe.repeatedAnchorUtf16
        $initialProxy = $probe.initialProxy
        $composingProxy = $probe.composingProxy
        $committedProxy = $probe.committedProxy
        $repeatedProxy = $probe.repeatedProxy
        Write-Output ("[web-smoke] IME 实测 focused=$focused initial=$initialText " +
            "initialSelUtf8=$initialCursor/$initialAnchor " +
            "initialSelUtf16=$initialCursorUtf16/$initialAnchorUtf16 " +
            "composing=$composingText preedit=$preedit committed=$committedText " +
            "repeat='$repeatedCommittedText'")
        Write-Output ("[web-smoke] IME 代理 initial='$([string]$initialProxy.value)' " +
            "selection=$([int]$initialProxy.selectionStart)/$([int]$initialProxy.selectionEnd) " +
            "composing='$([string]$composingProxy.value)' " +
            "committed='$([string]$committedProxy.value)' " +
            "selection=$([int]$committedProxy.selectionStart)/$([int]$committedProxy.selectionEnd) " +
            "repeated='$([string]$repeatedProxy.value)' " +
            "selection=$([int]$repeatedProxy.selectionStart)/$([int]$repeatedProxy.selectionEnd)")
        if (-not $focused) {
            Write-Output '[web-smoke] FAIL: IME 测试前 TextInput 没有获得焦点'
            $fail++
        } elseif ($initialText -ne 'admin') {
            Write-Output "[web-smoke] FAIL: IME 前正文应为 admin，实际 $initialText"
            $fail++
        } elseif ($composingText -ne 'admin' -or $preedit -ne 'ni') {
            Write-Output "[web-smoke] FAIL: 组字中应保持正文 admin 且 preedit=ni，实际 $composingText / $preedit"
            $fail++
        } elseif ($committedText -ne 'admin你') {
            Write-Output "[web-smoke] FAIL: IME 提交后应为 admin你，实际 $committedText"
            $fail++
        } elseif ($clearedPreedit -ne '') {
            Write-Output "[web-smoke] FAIL: IME 提交后预编辑串应清空，实际 $clearedPreedit"
            $fail++
        } elseif ($repeatedCommittedText -ne 'admin你你') {
            Write-Output ("[web-smoke] FAIL: compositionend 去重标记只应消费一次，" +
                "下一次相同输入应正常进入（实际 $repeatedCommittedText）")
            $fail++
        } elseif ([string]$initialProxy.value -ne $initialText -or
            [int]$initialProxy.selectionStart -ne $initialCursorUtf16 -or
            [int]$initialProxy.selectionEnd -ne $initialAnchorUtf16 -or
            -not (Test-SelectionDirectionMatch -Anchor $initialAnchorUtf16 `
                -Cursor $initialCursorUtf16 `
                -Direction ([string]$initialProxy.selectionDirection))) {
            Write-Output ("[web-smoke] FAIL: IME 初始隐藏代理未同步全文/选区" +
                "（proxy=$($initialProxy | ConvertTo-Json -Compress)）")
            $fail++
        } elseif ([string]$committedProxy.value -ne $committedText -or
            [int]$committedProxy.selectionStart -ne $committedCursorUtf16 -or
            [int]$committedProxy.selectionEnd -ne $committedAnchorUtf16 -or
            -not (Test-SelectionDirectionMatch -Anchor $committedAnchorUtf16 `
                -Cursor $committedCursorUtf16 `
                -Direction ([string]$committedProxy.selectionDirection))) {
            Write-Output ("[web-smoke] FAIL: IME 提交后隐藏代理未同步全文/选区" +
                "（proxy=$($committedProxy | ConvertTo-Json -Compress)）")
            $fail++
        } elseif ([string]$repeatedProxy.value -ne $repeatedCommittedText -or
            [int]$repeatedProxy.selectionStart -ne $repeatedCursorUtf16 -or
            [int]$repeatedProxy.selectionEnd -ne $repeatedAnchorUtf16 -or
            -not (Test-SelectionDirectionMatch -Anchor $repeatedAnchorUtf16 `
                -Cursor $repeatedCursorUtf16 `
                -Direction ([string]$repeatedProxy.selectionDirection))) {
            Write-Output ("[web-smoke] FAIL: 第二次提交后隐藏代理未同步全文/选区" +
                "（proxy=$($repeatedProxy | ConvertTo-Json -Compress)）")
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 5b) TextArea：多行 IME 全文/选区代理 ----
    Write-Output '==> textarea.html（多行 IME 组字、换行与全选替换）'
    try {
        $textareaUrl = "http://127.0.0.1:$port/textarea.html"
        $probe = Invoke-CdpProbe -Name 'textarea' -Url $textareaUrl `
            -UrlFragment 'textarea.html' -Scale '1' -Mode 'textarea'
        $initialText = [string]$probe.initialText
        $initialCursor = [int]$probe.initialCursor
        $initialAnchor = [int]$probe.initialAnchor
        $initialProxy = $probe.initialProxy
        $initialDom = $probe.initialDom
        $initialAx = $probe.initialAx
        $initialMirrorAx = $probe.initialMirrorAx
        $composingText = [string]$probe.composingText
        $composingPreedit = [string]$probe.composingPreedit
        $composingCursor = [int]$probe.composingCursor
        $composingAnchor = [int]$probe.composingAnchor
        $composingProxy = $probe.composingProxy
        $initialMirrorValue = ([string]$initialMirrorAx.value -replace '\r?\n', ' ')
        $initialMirrorExpected = ($initialText -replace '\r?\n', ' ')
        $insertedText = [string]$probe.insertedText
        $insertedExpectedText = [string]$probe.insertedExpectedText
        $insertedCursor = [int]$probe.insertedCursor
        $insertedExpectedCursor = [int]$probe.insertedExpectedCursor
        $insertedProxy = $probe.insertedProxy
        $newlineText = [string]$probe.newlineText
        $newlineExpectedText = [string]$probe.newlineExpectedText
        $newlineCursor = [int]$probe.newlineCursor
        $newlineExpectedCursor = [int]$probe.newlineExpectedCursor
        $newlineProxy = $probe.newlineProxy
        $selectedProxy = $probe.selectedProxy
        $replacedText = [string]$probe.replacedText
        $replacedCursor = [int]$probe.replacedCursor
        $replacedExpectedCursor = [int]$probe.replacedExpectedCursor
        $cdpInsertControl = $probe.cdpInsertControl
        $rawReplacementProxy = $probe.rawReplacementProxy
        $replacedProxy = $probe.replacedProxy
        $replacedAx = $probe.replacedAx
        $replacedMirrorAx = $probe.replacedMirrorAx
        $replacedMirrorValue = ([string]$replacedMirrorAx.value -replace '\r?\n', ' ')
        $replacedMirrorExpected = ($replacedText -replace '\r?\n', ' ')
        $afterText = [string]$probe.afterText
        $afterCursorUtf16 = [int]$probe.afterCursorUtf16
        $afterAnchorUtf16 = [int]$probe.afterAnchorUtf16
        $inputProxy = $probe.inputProxy
        $afterDom = $probe.afterDom
        $backText = [string]$probe.backText
        $backCursorUtf16 = [int]$probe.backCursorUtf16
        $backAnchorUtf16 = [int]$probe.backAnchorUtf16
        $backProxy = $probe.backProxy
        $backDom = $probe.backDom
        Write-Output ("[web-smoke] TextArea 实测 initial='$initialText' " +
            "initialProxy=$([int]$initialProxy.selectionStart)/$([int]$initialProxy.selectionEnd) " +
            "preedit='$composingPreedit' inserted='$insertedText' " +
            "newline='$newlineText' replaced='$replacedText' " +
            "after='$afterText' back='$backText'")
        Write-Output ("[web-smoke] TextArea 代理 initialDom=" +
            "active=$([string]$initialDom.activeId),inputHidden=$([string]$initialDom.inputHidden)," +
            "textareaHidden=$([string]$initialDom.textareaHidden),label=$([string]$initialDom.ariaLabel) " +
            "ax=$([string]$initialAx.role)/$([string]$initialAx.name)/multiline=$([string]$initialAx.multiline)/" +
            "focused=$([string]$initialAx.focused)/ignored=$([string]$initialAx.ignored) " +
            "mirrorAx=$([string]$initialMirrorAx.role)/$([string]$initialMirrorAx.name)/" +
            "multiline=$([string]$initialMirrorAx.multiline)/readonly=$([string]$initialMirrorAx.properties.readonly) " +
            "composing='$([string]$composingProxy.value)' " +
            "cdpInsertSelection=$([bool]$cdpInsertControl.retainedSelection)/" +
            "$([bool]$cdpInsertControl.collapsedAtEnd) " +
            "rawReplacement=$([int]$rawReplacementProxy.selectionStart)/" +
            "$([int]$rawReplacementProxy.selectionEnd) " +
            "after active=$([string]$afterDom.activeId),textareaHidden=$([string]$afterDom.textareaHidden) " +
            "back active=$([string]$backDom.activeId),inputHidden=$([string]$backDom.inputHidden)")

        $problems = [System.Collections.Generic.List[string]]::new()
        $proxyText = [string]$initialProxy.value
        $initialStart = [int]$initialProxy.selectionStart
        $initialEnd = [int]$initialProxy.selectionEnd
        $composingExpected =
            $proxyText.Substring(0, $initialStart) + 'ni' +
            $proxyText.Substring($initialEnd)
        $insertedProxyText = [string]$insertedProxy.value
        $insertedStart = [int]$insertedProxy.selectionStart
        $insertedEnd = [int]$insertedProxy.selectionEnd
        $newlineExpected =
            $insertedProxyText.Substring(0, $insertedStart) + "`n" +
            $insertedProxyText.Substring($insertedEnd)

        if (-not [bool]$probe.focused) {
            $problems.Add('TextArea 没有获得焦点')
        }
        if ($initialText -ne "第一行`n第二行" -or
            [string]$initialProxy.value -ne $initialText) {
            $problems.Add("多行初始正文错误：probe='$initialText' proxy='$($initialProxy.value)'")
        }
        if ($initialDom.activeId -ne 'y901-ime-multiline' -or
            [string]$initialDom.inputHidden -ne 'true' -or
            [string]$initialDom.textareaHidden -eq 'true') {
            $problems.Add("多行初始代理切换错误：$($initialDom | ConvertTo-Json -Compress)")
        }
        if ([string]::IsNullOrEmpty([string]$initialDom.ariaLabel)) {
            $problems.Add('多行初始焦点代理没有 aria-label')
        }
        if (-not [bool]$initialAx.found -or
            [bool]$initialAx.ignored -or
            [string]$initialAx.role -ne 'textbox' -or
            [string]$initialAx.name -ne '备注' -or
            [string]$initialAx.value -ne $initialText -or
            -not [bool]$initialAx.multiline -or
            -not [bool]$initialAx.focused) {
            $problems.Add("多行隐藏 textarea 的 Chrome AXTree 不对：$($initialAx | ConvertTo-Json -Compress)")
        }
        if (-not [bool]$initialMirrorAx.found -or
            [bool]$initialMirrorAx.ignored -or
            [string]$initialMirrorAx.role -ne 'textbox' -or
            [string]$initialMirrorAx.name -ne '备注' -or
            $initialMirrorValue -ne $initialMirrorExpected -or
            -not [bool]$initialMirrorAx.multiline -or
            [bool]$initialMirrorAx.focused -or
            -not ($initialMirrorAx.properties.readonly -eq $false -or
                [string]$initialMirrorAx.properties.readonly -eq 'false')) {
            $problems.Add("ARIA 多行镜像未声明可编辑语义或值不对：$($initialMirrorAx | ConvertTo-Json -Compress)")
        }
        if ($composingText -ne $initialText -or
            $composingPreedit -ne 'ni' -or
            $composingCursor -ne $initialCursor -or
            $composingAnchor -ne $initialAnchor) {
            $problems.Add("组字期间 TextArea 状态错误：text='$composingText' preedit='$composingPreedit' sel=$composingCursor/$composingAnchor")
        }
        if ([string]$composingProxy.value -ne $composingExpected -or
            [int]$composingProxy.selectionStart -ne ($initialStart + 2) -or
            [int]$composingProxy.selectionEnd -ne ($initialStart + 2)) {
            $problems.Add("组字期间隐藏 textarea 未保留全文+候选：$($composingProxy | ConvertTo-Json -Compress)")
        }
        if ($insertedText -ne $insertedExpectedText -or
            $insertedCursor -ne $insertedExpectedCursor -or
            [string]$insertedProxy.value -ne $insertedText -or
            [int]$insertedProxy.selectionStart -ne ($initialStart + 1) -or
            [int]$insertedProxy.selectionEnd -ne ($initialStart + 1)) {
            $problems.Add("多行组字提交后正文/光标错误：text='$insertedText' cursor=$insertedCursor/$insertedExpectedCursor")
        }
        if ($newlineText -ne $newlineExpected -or
            $newlineText -ne $newlineExpectedText -or
            $newlineCursor -ne $newlineExpectedCursor -or
            [string]$newlineProxy.value -ne $newlineText -or
            [int]$newlineProxy.selectionStart -ne ($initialStart + 2) -or
            [int]$newlineProxy.selectionEnd -ne ($initialStart + 2)) {
            $problems.Add("多行换行写回错误：text='$newlineText' cursor=$newlineCursor/$newlineExpectedCursor")
        }
        if ([int]$selectedProxy.selectionStart -ne 0 -or
            [int]$selectedProxy.selectionEnd -ne ([string]$selectedProxy.value).Length) {
            $problems.Add("Ctrl+A 未选中隐藏 textarea 全文：$($selectedProxy | ConvertTo-Json -Compress)")
        }
        if ($replacedText -ne "替换`n完成" -or
            $replacedCursor -ne $replacedExpectedCursor -or
            [string]$replacedProxy.value -ne $replacedText -or
            [int]$replacedProxy.selectionStart -ne $replacedText.Length -or
            [int]$replacedProxy.selectionEnd -ne $replacedText.Length) {
            $problems.Add("多行全选替换错误：text='$replacedText' cursor=$replacedCursor/$replacedExpectedCursor")
        }
        if (-not [bool]$replacedAx.found -or
            [bool]$replacedAx.ignored -or
            [string]$replacedAx.role -ne 'textbox' -or
            [string]$replacedAx.name -ne '备注' -or
            [string]$replacedAx.value -ne $replacedText -or
            -not [bool]$replacedAx.multiline -or
            -not [bool]$replacedAx.focused) {
            $problems.Add("多行替换正文没有同步到 Chrome AXTree：$($replacedAx | ConvertTo-Json -Compress)")
        }
        if (-not [bool]$replacedMirrorAx.found -or
            [bool]$replacedMirrorAx.ignored -or
            [string]$replacedMirrorAx.role -ne 'textbox' -or
            [string]$replacedMirrorAx.name -ne '备注' -or
            $replacedMirrorValue -ne $replacedMirrorExpected -or
            -not [bool]$replacedMirrorAx.multiline -or
            [bool]$replacedMirrorAx.focused -or
            -not ($replacedMirrorAx.properties.readonly -eq $false -or
                [string]$replacedMirrorAx.properties.readonly -eq 'false')) {
            $problems.Add("ARIA 多行镜像替换后正文/可编辑语义不对：$($replacedMirrorAx | ConvertTo-Json -Compress)")
        }
        if ($afterText -ne 'tail' -or
            [string]$inputProxy.value -ne 'tail' -or
            [int]$inputProxy.selectionStart -ne
                [Math]::Min($afterCursorUtf16, $afterAnchorUtf16) -or
            [int]$inputProxy.selectionEnd -ne
                [Math]::Max($afterCursorUtf16, $afterAnchorUtf16) -or
            -not (Test-SelectionDirectionMatch -Anchor $afterAnchorUtf16 `
                -Cursor $afterCursorUtf16 `
                -Direction ([string]$inputProxy.selectionDirection)) -or
            $afterDom.activeId -ne 'y901-ime' -or
            [string]$afterDom.textareaHidden -ne 'true') {
            $problems.Add("切到单行 TextInput 后代理错误：$($afterDom | ConvertTo-Json -Compress)")
        }
        if ($backText -ne $replacedText -or
            [string]$backProxy.value -ne $backText -or
            [int]$backProxy.selectionStart -ne
                [Math]::Min($backCursorUtf16, $backAnchorUtf16) -or
            [int]$backProxy.selectionEnd -ne
                [Math]::Max($backCursorUtf16, $backAnchorUtf16) -or
            -not (Test-SelectionDirectionMatch -Anchor $backAnchorUtf16 `
                -Cursor $backCursorUtf16 `
                -Direction ([string]$backProxy.selectionDirection)) -or
            $backDom.activeId -ne 'y901-ime-multiline' -or
            [string]$backDom.inputHidden -ne 'true') {
            $problems.Add("切回多行 TextArea 后正文/代理错误：text='$backText' dom=$($backDom | ConvertTo-Json -Compress)")
        }
        foreach ($problem in $problems) {
            Write-Output "[web-smoke] FAIL: $problem"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 6) keyup + 长按 repeat ----
    Write-Output '==> interaction.html（长按 repeat + keyup）'
    try {
        $probe = Invoke-CdpProbe -Name 'keys' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'keys'
        $keyDown = [int]$probe.keyDown
        $keyRepeat = [int]$probe.keyRepeat
        $keyUp = [int]$probe.keyUp
        $lastKey = [string]$probe.lastKey
        Write-Output ("[web-smoke] 键盘事件 keyDown=$keyDown keyRepeat=$keyRepeat " +
            "keyUp=$keyUp last=$lastKey")
        if ($keyDown -lt 1 -or $keyRepeat -lt 1 -or $keyUp -lt 1) {
            Write-Output "[web-smoke] FAIL: 应收到 keyDown/keyRepeat/keyUp，实际 $keyDown/$keyRepeat/$keyUp"
            $fail++
        } elseif ($lastKey -ne 'Down') {
            Write-Output "[web-smoke] FAIL: 最后一个键应为 Down，实际 $lastKey"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 7) 浏览器 FileDrop 元数据 ----
    Write-Output '==> interaction.html（真实文件拖放元数据）'
    try {
        $probe = Invoke-CdpProbe -Name 'drop' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'drop'
        $dropCount = [int]$probe.dropCount
        $fileCount = [int]$probe.fileCount
        $status = [string]$probe.status
        Write-Output ("[web-smoke] 文件拖放 count=$dropCount " +
            "files=$fileCount privacy=$($probe.privacy | ConvertTo-Json -Compress)")
        Write-Output "[web-smoke] 状态行 = $status"
        if ($dropCount -lt 1) {
            Write-Output '[web-smoke] FAIL: Host 没有收到 FileDrop'
            $fail++
        } elseif ($fileCount -ne 3) {
            Write-Output "[web-smoke] FAIL: 拖入文件数量不对：$fileCount"
            $fail++
        } elseif ($status -notmatch '拖入 3 个文件' -or
            $status -match 'FILE_SECRET_901') {
            Write-Output "[web-smoke] FAIL: 状态行没有安全地显示拖入文件数量：$status"
            $fail++
        } elseif ([bool]$probe.privacy.eventHasFilesField -or
            [bool]$probe.privacy.snapshotFilesField -or
            [bool]$probe.privacy.eventSentinelLeaked -or
            [bool]$probe.privacy.snapshotSentinelLeaked -or
            [bool]$probe.privacy.bodySentinelLeaked) {
            Write-Output ("[web-smoke] FAIL: 拖放元数据进入 hostEvents / 调试快照：" +
                ($probe.privacy | ConvertTo-Json -Compress))
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 8) 隐藏 ARIA 镜像：真实 Chrome 无障碍树 ----
    Write-Output '==> a11y.html（隐藏 ARIA 镜像 + Chrome AXTree）'
    try {
        $a11yUrl = "http://127.0.0.1:$port/a11y.html"
        $probe = Invoke-CdpProbe -Name 'a11y' -Url $a11yUrl `
            -UrlFragment 'a11y.html' -Scale '1' -Mode 'a11y'
        $domRole = [string]$probe.dom.role
        $nodeCount = [int]$probe.dom.count
        $activeId = [string]$probe.dom.activeId
        $userRole = [string]$probe.dom.userRole
        $userLabel = [string]$probe.dom.userLabel
        $userValue = [string]$probe.dom.userValue
        $focused = [bool]$probe.dom.focused
        $typedValue = [string]$probe.dom.typedValue
        $axTextboxValue = [string]$probe.ax.textboxValue
        $htmlIdCount = [int]$probe.dom.htmlIdCount
        $uniqueHtmlIdCount = [int]$probe.dom.uniqueHtmlIdCount
        $activeDescendantCount = [int]$probe.dom.activeDescendantCount
        $activeDescendantValid = [bool]$probe.dom.activeDescendantValid
        $imeRole = [string]$probe.dom.imeRole
        $imeLabel = [string]$probe.dom.imeLabel
        $imeDescription = [string]$probe.dom.imeDescription
        $imeRoleDescription = [string]$probe.dom.imeRoleDescription
        $imeValue = [string]$probe.dom.imeValue
        $focusRole = [string]$probe.ax.focusRole
        $focusName = [string]$probe.ax.focusName
        $focusValue = [string]$probe.ax.focusValue
        $focusDescription = [string]$probe.ax.focusDescription
        $passwordRole = [string]$probe.dom.password.role
        $passwordLabel = [string]$probe.dom.password.label
        $passwordSensitive = [bool]$probe.dom.password.sensitive
        $passwordValue = [string]$probe.dom.password.value
        $passwordFocused = [bool]$probe.dom.password.focused
        $passwordLeakCount = [int]$probe.dom.password.secretLeakCount
        $passwordImeLabel = [string]$probe.dom.password.imeLabel
        $passwordImeDescription = [string]$probe.dom.password.imeDescription
        $passwordImeValue = [string]$probe.dom.password.imeValue
        $passwordImeType = [string]$probe.dom.password.imeType
        $passwordCompositionFocused = @($probe.dom.password.compositionFocused)
        $sensitiveSwitch = $probe.dom.sensitiveSwitch
        $sensitiveSwitchStaleLength = [int]$sensitiveSwitch.staleValueLengthBefore
        $sensitiveSwitchValueLengthAfter = [int]$sensitiveSwitch.imeValueLengthAfter
        $sensitiveSwitchTypeAfter = [string]$sensitiveSwitch.imeTypeAfter
        $sensitiveSwitchProxyAfter = [string]$sensitiveSwitch.proxyIdAfter
        $sensitiveSwitchActiveAfter = [string]$sensitiveSwitch.activeIdAfter
        $sensitiveSwitchAxLeak = [bool]$sensitiveSwitch.staleLeakedInFocusedAx
        $passwordCompositionLeak = @($passwordCompositionFocused | Where-Object {
            ([string]$_.name).Contains('ni') -or
            ([string]$_.value).Contains('ni') -or
            ([string]$_.description).Contains('ni')
        }).Count -gt 0
        $passwordMirrorValue = [string]$probe.ax.passwordMirrorValue
        $passwordFocusName = [string]$probe.ax.passwordFocusName
        $passwordFocusValue = [string]$probe.ax.passwordFocusValue
        $passwordFocusDescription = [string]$probe.ax.passwordFocusDescription
        $secretNoteRole = [string]$probe.dom.secretNote.role
        $secretNoteLabel = [string]$probe.dom.secretNote.label
        $secretNoteSensitive = [bool]$probe.dom.secretNote.sensitive
        $secretNoteValue = [string]$probe.dom.secretNote.value
        $secretNoteLeakCount = [int]$probe.dom.secretNote.secretLeakCount
        $secretNoteAxValue = [string]$probe.ax.secretNoteValue
        $saveFocusFocused = [bool]$probe.dom.saveFocus.focused
        $saveFocusImeLabel = [string]$probe.dom.saveFocus.imeLabel
        $saveFocusImeDescription = [string]$probe.dom.saveFocus.imeDescription
        $saveFocusImeValue = [string]$probe.dom.saveFocus.imeValue
        $saveFocusAxName = [string]$probe.dom.saveFocus.axName
        $saveFocusAxValue = [string]$probe.dom.saveFocus.axValue
        $saveFocusAxDescription = [string]$probe.dom.saveFocus.axDescription
        $ariaActivationId = [string]$probe.dom.ariaActivation.id
        $ariaActivationDomId = [string]$probe.dom.ariaActivation.domId
        $ariaActivationRole = [string]$probe.dom.ariaActivation.role
        $ariaActivationLabel = [string]$probe.dom.ariaActivation.label
        $ariaActivationBefore = [int]$probe.dom.ariaActivation.beforeCommandCount
        $ariaActivationAfter = [int]$probe.dom.ariaActivation.afterCommandCount
        $ariaActivationDelta = [int]$probe.dom.ariaActivation.commandDelta
        $ariaActivationLastCommand = [string]$probe.dom.ariaActivation.lastCommand
        $ariaActivationActiveBefore = [string]$probe.dom.ariaActivation.activeIdBefore
        $ariaActivationActiveAfter = [string]$probe.dom.ariaActivation.activeIdAfter
        $ariaActivationFocusedAfter = @($probe.dom.ariaActivation.focusedAfter |
            ForEach-Object { [string]$_ })
        $axActiveDescProperty = [string]$probe.dom.activeDescendant.property
        $axActiveDescType = [string]$probe.dom.activeDescendant.type
        $axActiveDescIdref = [string]$probe.dom.activeDescendant.relatedNodes[0].idref
        $axActiveDescBackendId = [int]$probe.dom.activeDescendant.relatedNodes[0].backendDOMNodeId
        $axActiveDescRelatedRole = [string]$probe.dom.activeDescendant.relatedNodes[0].role
        Write-Output ("[web-smoke] ARIA DOM role=$domRole nodes=$nodeCount " +
            "user=$userRole/$userLabel/$userValue focused=$focused typed=$typedValue " +
            "htmlIds=$htmlIdCount/$uniqueHtmlIdCount active=$activeId " +
            "activeDesc=$activeDescendantCount valid=$activeDescendantValid")
        if ($activeDescendantCount -gt 0) {
            Write-Output ("[web-smoke] ARIA activeDescendant=" +
                ($probe.dom.activeDescendants | ConvertTo-Json -Compress))
        }
        Write-Output ("[web-smoke] AXTree application=$($probe.ax.application) " +
            "textbox=$($probe.ax.textbox) value=$axTextboxValue " +
            "button=$($probe.ax.button) mirrorFocused=$($probe.ax.mirrorFocused) " +
            "(expected False; real focus is active=$activeId)")
        Write-Output ("[web-smoke] 焦点代理 ime=$imeRole/$imeLabel/$imeRoleDescription " +
            "desc=$imeDescription value='$imeValue'")
        Write-Output ("[web-smoke] AX 焦点 role=$focusRole name=$focusName " +
            "value='$focusValue' desc=$focusDescription")
        Write-Output ("[web-smoke] 敏感密码框 role=$passwordRole/$passwordLabel " +
            "sensitive=$passwordSensitive mirrorValue='$passwordValue' " +
            "focused=$passwordFocused leak=$passwordLeakCount")
        Write-Output ("[web-smoke] 敏感焦点代理 ime=$passwordImeLabel desc=$passwordImeDescription " +
            "value='$passwordImeValue' AX=$passwordFocusName/" +
            "'$passwordFocusValue'/$passwordFocusDescription mirrorAX='$passwordMirrorValue'")
        Write-Output ("[web-smoke] 密码 IME 桥 type=$passwordImeType AX预编辑节点=" +
            ($passwordCompositionFocused | ConvertTo-Json -Compress))
        Write-Output ("[web-smoke] 敏感 A->B 预编辑 staleLength=$sensitiveSwitchStaleLength " +
            "clearedLength=$sensitiveSwitchValueLengthAfter type=$sensitiveSwitchTypeAfter " +
            "proxy=$sensitiveSwitchProxyAfter active=$sensitiveSwitchActiveAfter " +
            "axLeak=$sensitiveSwitchAxLeak")
        Write-Output ("[web-smoke] 敏感多行 TextArea role=$secretNoteRole/$secretNoteLabel " +
            "sensitive=$secretNoteSensitive mirrorValue='$secretNoteValue' " +
            "leak=$secretNoteLeakCount AX='$secretNoteAxValue'")
        Write-Output ("[web-smoke] 非文本焦点代理 save=$saveFocusImeLabel " +
            "desc=$saveFocusImeDescription value='$saveFocusImeValue' " +
            "AX=$saveFocusAxName/'$saveFocusAxValue'/$saveFocusAxDescription")
        Write-Output ("[web-smoke] ARIA 委托激活 id=$ariaActivationId " +
            "dom=$ariaActivationDomId role=$ariaActivationRole label=$ariaActivationLabel " +
            "command=$ariaActivationLastCommand delta=$ariaActivationDelta " +
            "active=$ariaActivationActiveBefore->$ariaActivationActiveAfter " +
            "focused=$($ariaActivationFocusedAfter -join ',')")
        Write-Output ("[web-smoke] AX activeDescendant property=$axActiveDescProperty " +
            "type=$axActiveDescType idref=$axActiveDescIdref " +
            "backend=$axActiveDescBackendId relatedRole=$axActiveDescRelatedRole")
        Write-Output ("[web-smoke] AXTree focused=" +
            ($probe.ax.focused | ConvertTo-Json -Compress))
        if ($domRole -ne 'application' -or $nodeCount -lt 10) {
            Write-Output "[web-smoke] FAIL: ARIA 容器或节点不足（role=$domRole nodes=$nodeCount）"
            $fail++
        } elseif (-not [bool]$probe.dom.visuallyHidden) {
            Write-Output '[web-smoke] FAIL: ARIA 容器没有使用“视觉隐藏但对 AT 可见”的样式'
            $fail++
        } elseif ($userRole -ne 'textbox' -or $userLabel -ne '用户名') {
            Write-Output "[web-smoke] FAIL: TextInput 的 ARIA 角色/名字不对：$userRole/$userLabel"
            $fail++
        } elseif (-not $focused -or $typedValue -ne 'adminZ') {
            Write-Output "[web-smoke] FAIL: ARIA 焦点或动态值未更新：focused=$focused typed=$typedValue"
            $fail++
        } elseif ($activeId -ne 'y901-ime') {
            Write-Output "[web-smoke] FAIL: ARIA 镜像抢走了真实焦点：active=$activeId（应为 y901-ime）"
            $fail++
        } elseif ($htmlIdCount -ne $nodeCount -or $uniqueHtmlIdCount -ne $nodeCount) {
            Write-Output ("[web-smoke] FAIL: ARIA 镜像的 HTML id 不完整或不唯一：" +
                "nodes=$nodeCount ids=$htmlIdCount unique=$uniqueHtmlIdCount")
            $fail++
        } elseif ($activeDescendantCount -lt 1 -or -not $activeDescendantValid) {
            Write-Output ("[web-smoke] FAIL: aria-activedescendant 缺失或指向镜像外的节点：" +
                "count=$activeDescendantCount valid=$activeDescendantValid")
            $fail++
        } elseif ($imeRole -ne '') {
            Write-Output "[web-smoke] FAIL: 焦点代理不应改 IME 桥的原生 role：$imeRole"
            $fail++
        } elseif ($imeValue -ne $typedValue) {
            Write-Output ("[web-smoke] FAIL: 单行非敏感 TextInput 的隐藏 IME " +
                "应镜像全文：'$imeValue'（期望 '$typedValue'）")
            $fail++
        } elseif ($imeLabel -ne '用户名' -or $imeRoleDescription -ne '') {
            Write-Output ("[web-smoke] FAIL: 焦点代理名字/角色说明不对：" +
                "$imeLabel/$imeRoleDescription")
            $fail++
        } elseif ($imeDescription -notmatch 'adminZ') {
            Write-Output "[web-smoke] FAIL: 焦点代理描述没有同步当前值：$imeDescription"
            $fail++
        } elseif ($passwordRole -ne 'textbox' -or $passwordLabel -ne '密码' -or
            -not $passwordSensitive) {
            Write-Output ("[web-smoke] FAIL: 密码框的 ARIA 角色/名字/敏感标记不对：" +
                "$passwordRole/$passwordLabel sensitive=$passwordSensitive")
            $fail++
        } elseif ($passwordValue -ne '敏感内容已隐藏' -or $passwordLeakCount -ne 0) {
            Write-Output ("[web-smoke] FAIL: 敏感值进入 ARIA 镜像：" +
                "value='$passwordValue' leak=$passwordLeakCount")
            $fail++
        } elseif (-not $passwordFocused -or $passwordImeLabel -ne '密码' -or
            $passwordImeDescription -notmatch '敏感内容已隐藏' -or $passwordImeValue -ne '') {
            Write-Output ("[web-smoke] FAIL: 敏感焦点代理不对：" +
                "focused=$passwordFocused ime=$passwordImeLabel/$passwordImeDescription " +
                "value='$passwordImeValue'")
            $fail++
        } elseif ($passwordFocusName -ne '密码' -or $passwordFocusValue -ne '' -or
            $passwordFocusDescription -notmatch '敏感内容已隐藏' -or
            $passwordMirrorValue -ne '敏感内容已隐藏') {
            Write-Output ("[web-smoke] FAIL: Chrome AXTree 的敏感值遮蔽不对：" +
                "focus=$passwordFocusName/'$passwordFocusValue'/$passwordFocusDescription " +
                "mirror='$passwordMirrorValue'")
            $fail++
        } elseif ($passwordImeType -ne 'password') {
            Write-Output ("[web-smoke] FAIL: 敏感密码框聚焦时 IME 桥应为 type=password，" +
                "实际 '$passwordImeType'")
            $fail++
        } elseif ($passwordCompositionLeak) {
            Write-Output ("[web-smoke] FAIL: IME 预编辑串进入了密码框的 Chrome AXTree：" +
                ($passwordCompositionFocused | ConvertTo-Json -Compress))
            $fail++
        } elseif ($sensitiveSwitchStaleLength -lt 1 -or
            $sensitiveSwitchValueLengthAfter -ne 0 -or
            $sensitiveSwitchTypeAfter -ne 'password' -or
            $sensitiveSwitchProxyAfter -ne 'secret-note' -or
            $sensitiveSwitchActiveAfter -ne 'y901-ime' -or
            $sensitiveSwitchAxLeak) {
            Write-Output ("[web-smoke] FAIL: 敏感字段 A->B 没有清空残留 IME 状态：" +
                ($sensitiveSwitch | ConvertTo-Json -Compress))
            $fail++
        } elseif ($secretNoteRole -ne 'textbox' -or $secretNoteLabel -ne '敏感备注' -or
            -not $secretNoteSensitive -or
            $secretNoteValue -ne '敏感内容已隐藏' -or
            $secretNoteLeakCount -ne 0 -or
            $secretNoteAxValue -ne '敏感内容已隐藏') {
            Write-Output ("[web-smoke] FAIL: 敏感多行 TextArea 的 ARIA/AX 遮蔽不对：" +
                "role=$secretNoteRole label=$secretNoteLabel sensitive=$secretNoteSensitive " +
                "mirror='$secretNoteValue' leak=$secretNoteLeakCount AX='$secretNoteAxValue'")
            $fail++
        } elseif (-not $saveFocusFocused -or $saveFocusImeLabel -ne '保存' -or
            $saveFocusImeDescription -notmatch '按钮' -or $saveFocusImeValue -ne '' -or
            $saveFocusAxName -ne '保存' -or $saveFocusAxValue -ne '' -or
            $saveFocusAxDescription -notmatch '按钮') {
            Write-Output ("[web-smoke] FAIL: 非文本焦点代理不对：" +
                "focused=$saveFocusFocused ime=$saveFocusImeLabel/$saveFocusImeDescription " +
                "value='$saveFocusImeValue' AX=$saveFocusAxName/" +
                "'$saveFocusAxValue'/$saveFocusAxDescription")
            $fail++
        } elseif ($ariaActivationId -ne 'save' -or
            $ariaActivationDomId -ne 'y901-a11y-save' -or
            $ariaActivationRole -ne 'button' -or
            $ariaActivationLabel -ne '保存' -or
            $ariaActivationDelta -ne 1 -or
            $ariaActivationLastCommand -ne 'save' -or
            $ariaActivationActiveBefore -ne 'y901-ime' -or
            $ariaActivationActiveAfter -ne 'y901-ime' -or
            $ariaActivationFocusedAfter.Count -ne 1 -or
            $ariaActivationFocusedAfter[0] -ne 'save') {
            Write-Output ("[web-smoke] FAIL: ARIA 委托 click 没有正确激活真实控件：" +
                "id=$ariaActivationId dom=$ariaActivationDomId role=$ariaActivationRole " +
                "label=$ariaActivationLabel command=$ariaActivationLastCommand " +
                "before=$ariaActivationBefore after=$ariaActivationAfter " +
                "delta=$ariaActivationDelta active=$ariaActivationActiveBefore->" +
                "$ariaActivationActiveAfter focused=$($ariaActivationFocusedAfter -join ',')")
            $fail++
        } elseif ($axActiveDescProperty -ne 'activedescendant' -or
            $axActiveDescType -ne 'idref' -or
            $axActiveDescIdref -ne 'y901-a11y-history_u23_r0c0' -or
            $axActiveDescBackendId -le 0 -or $axActiveDescRelatedRole -ne 'cell') {
            Write-Output ("[web-smoke] FAIL: Chrome AXTree 的活动后代关系不对：" +
                "property=$axActiveDescProperty type=$axActiveDescType " +
                "idref=$axActiveDescIdref backend=$axActiveDescBackendId " +
                "role=$axActiveDescRelatedRole")
            $fail++
        } elseif ($axTextboxValue -ne 'adminZ') {
            Write-Output "[web-smoke] FAIL: Chrome AXTree 的 textbox 值不对：$axTextboxValue（应为 adminZ）"
            $fail++
        } elseif ($focusRole -ne 'textbox' -or $focusName -ne '用户名' -or
            $focusValue -ne $typedValue -or $focusDescription -notmatch 'adminZ') {
            Write-Output ("[web-smoke] FAIL: AXTree 焦点代理不对：" +
                "role=$focusRole name=$focusName value='$focusValue' desc=$focusDescription")
            $fail++
        } elseif ([bool]$probe.ax.mirrorFocused) {
            Write-Output '[web-smoke] FAIL: ARIA 镜像节点不应成为 AXTree 焦点（真实焦点属于 y901-ime）'
            $fail++
        } elseif (-not [bool]$probe.ax.application -or -not [bool]$probe.ax.textbox -or
            -not [bool]$probe.ax.button) {
            Write-Output '[web-smoke] FAIL: Chrome AXTree 没有暴露 application/textbox/button'
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 8a-lazy) ARIA 在 body 晚到后必须惰性补建 ----
    Write-Output '==> a11y.html（body 延迟后的 ARIA 惰性重试）'
    try {
        $a11yUrl = "http://127.0.0.1:$port/a11y.html"
        $probe = Invoke-CdpProbe -Name 'a11y-lazy' -Url $a11yUrl `
            -UrlFragment 'a11y.html' -Scale '1' -Mode 'a11y-lazy'
        if (-not [bool]$probe.bodyGone -or -not [bool]$probe.bodyReady -or
            [bool]$probe.ariaBefore -or -not [bool]$probe.ariaAfter -or
            [string]$probe.role -ne 'application' -or [int]$probe.nodes -le 0 -or
            -not [bool]$probe.imeInput -or -not [bool]$probe.imeTextarea -or
            [int]$probe.imeInputCount -ne 1 -or [int]$probe.imeTextareaCount -ne 1 -or
            [string]$probe.imeInputTag -ne 'INPUT' -or
            [string]$probe.imeTextareaTag -ne 'TEXTAREA' -or [bool]$probe.focusStolen) {
            Write-Output "[web-smoke] FAIL: ARIA 惰性重试断言失败：$($probe | ConvertTo-Json -Compress)"
            $fail++
        } else {
            Write-Output (
                "[web-smoke] ARIA lazy retry role=$($probe.role) nodes=$($probe.nodes) " +
                "before=$($probe.ariaBefore) after=$($probe.ariaAfter) " +
                "ime=$($probe.imeInput)/$($probe.imeTextarea) " +
                "focusStolen=$($probe.focusStolen)"
            )
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 8b) a11y-form：required / invalid 焦点代理 + alert live region ----
    Write-Output '==> a11y-form.html（required / invalid / alert live region）'
    try {
        $a11yFormUrl = "http://127.0.0.1:$port/a11y-form.html"
        $probe = Invoke-CdpProbe -Name 'a11y-form' -Url $a11yFormUrl `
            -UrlFragment 'a11y-form.html' -Scale '1' -Mode 'a11y-form' -TimeoutMs 25000
        $initial = $probe.initial
        $email = $probe.email
        $emailIdle = $probe.emailIdle
        $phone = $probe.phone
        $phoneIdle = $probe.phoneIdle
        $emailAgain = $probe.emailAgain
        $sensitive = $probe.sensitive
        $freshness = $probe.freshness
        $config = $probe.config
        $backendIds = $probe.backendNodeIds
        $activeCellDomId = [string]$config.activeCellDomId
        $sensitiveGroupId = [string]$config.sensitiveGroupId
        $sensitivePlaceholder = '敏感内容已隐藏'
        $expectedLiveRegionId = 'y901-live'
        $liveRegionBackendId = [int]$backendIds.liveRegion
        $sensitiveGroupBackendId = [int]$backendIds.sensitiveGroup
        $genericAnnouncement = [string]$config.sensitiveAnnouncement
        $emailAnnouncement = [string]$config.emailAnnouncement
        $emailWrites = [int]$email.observer.textMutations
        $emailIdleWrites = [int]$emailIdle.observer.textMutations
        $phoneWrites = [int]$phone.observer.textMutations
        $phoneIdleWrites = [int]$phoneIdle.observer.textMutations
        $emailAgainWrites = [int]$emailAgain.observer.textMutations
        $sensitiveWrites = [int]$sensitive.observer.textMutations
        $freshnessTamper = $freshness.tamper
        $freshnessTamperWrites = [int]$freshness.tamperWrites
        $freshnessNode = $freshness.node
        $freshnessRecovered = $freshness.recovered
        $freshnessLiveMove = $freshness.liveMove
        $freshnessRecovery = $freshness.recovery
        $freshnessRecoveredObserver = $freshness.recoveredObserver
        $freshnessIdleObserver = $freshness.idleObserver
        $freshnessIdleRecovery = $freshness.idleRecovery
        $freshnessRecoveredWrites = [int]$freshness.recoveredWrites
        $freshnessIdleWrites = [int]$freshness.idleWrites
        $freshnessIdleLiveText = [string]$freshness.idleLiveText
        $freshnessIdleProxyId = [string]$freshness.idleProxyId
        $topologyRecovery = $probe.topologyRecovery
        $contentRecovery = $probe.contentRecovery
        $imeReplacement = $probe.imeReplacement
        $reconcile = $probe.reconcile
        $reconcileSeed = $reconcile.seed
        $reconcileEmail = $reconcile.afterEmailFocus
        $reconcileRowClick = $reconcile.afterRowClick
        $reconcilePhone = $reconcile.afterPhoneFocus
        $reconcileChildTamper = $reconcile.childTamper
        $reconcileChild = $reconcile.childRecovered.node
        $reconcileChildSurface = $reconcile.childRecovered.surface

        Write-Output ("[web-smoke] a11y-form DOM role=$($initial.role) nodes=$($initial.count) " +
            "wrapped=$($initial.mirror.wrappedNodeCount)/$($initial.count) " +
            "textbox=$($initial.roles.textbox) group=$($initial.roles.group) " +
            "table=$($initial.roles.table) cell=$($initial.roles.cell) " +
            "active=$($initial.activeId) activeDesc=$($initial.activeDescendantCount) " +
            "valid=$($initial.activeDescendantValid)")
        Write-Output ("[web-smoke] a11y-form initial nodes email=$($initial.nodes.emailInput.role)/" +
            "$($initial.nodes.emailInput.label) phone=$($initial.nodes.phoneInput.role)/" +
            "$($initial.nodes.phoneInput.label) sensitive=$($initial.nodes.sensitiveInput.role)/" +
            "$($initial.nodes.sensitiveInput.label) sensitiveGroup=$($initial.nodes.sensitiveGroup.role)/" +
            "$($initial.nodes.sensitiveGroup.sensitive) table=$($initial.nodes.table.role)/" +
            "$($initial.nodes.table.label) cell=$($initial.nodes.activeCell.domId)")
        Write-Output ("[web-smoke] a11y-form AX app=$($initial.axApplication)/" +
            "$($initial.axApplicationName) textboxes=$(@($initial.axTextboxNames) -join ',') " +
            "groups=$(@($initial.axGroupNames) -join ',') table=$($initial.axTable.name) " +
            "cells=$($initial.axCellCount) activeDesc=" +
            "$($initial.axActiveDescendant.properties) idref=" +
            "$(@($initial.axActiveDescendant.relatedNodes)[0].idref) role=" +
            "$(@($initial.axActiveDescendant.relatedNodes)[0].role) " +
            "sensitiveGroup=$($initial.axSensitiveGroup.role)/" +
            "$($initial.axSensitiveGroup.backendDOMNodeId) " +
            "desc='$($initial.axSensitiveGroup.description)'")
        Write-Output ("[web-smoke] a11y-form email ime=$($email.ime.label)/" +
            "required=$($email.ime.required) invalid=$($email.ime.invalid) " +
            "proxy=$($email.ime.proxyId) desc=$($email.ime.description) " +
            "live='$($email.liveRegion.text)' axFocus=" +
            "$($email.axFocus.required)/$($email.axFocus.invalid) " +
            "axMirror=$($email.axMirror.required)/$($email.axMirror.invalid)")
        Write-Output ("[web-smoke] a11y-form live role=$($email.liveRegion.role) " +
            "live=$($email.liveRegion.live) atomic=$($email.liveRegion.atomic) " +
            "id=$($email.liveRegion.id) backend=$liveRegionBackendId " +
            "hidden=$($email.liveRegion.visuallyHidden) direct=$($email.liveRegion.directChild) " +
            "inWrapper=$($email.liveRegion.insideContentWrapper) " +
            "axBackend=$($email.axLiveRegion.backendDOMNodeId) axMatch=$($email.axLiveRegion.matched) " +
            "axRole=$($email.axLiveRegion.role) axLive=$($email.axLiveRegion.live) " +
            "axAtomic=$($email.axLiveRegion.atomic) axText='$($email.axLiveRegion.text)'")
        Write-Output ("[web-smoke] a11y-form focus email=$($email.activeId) " +
            "focused=$(@($email.focusedIds) -join ',') axIme=$($email.axFocusedIsIme) " +
            "axMirrorFocused=$($email.axMirrorFocused) writes=" +
            "$emailWrites->$emailIdleWrites phone=$phoneWrites->$phoneIdleWrites " +
            "again=$emailAgainWrites sensitive=$sensitiveWrites")
        Write-Output ("[web-smoke] a11y-form phone required=$($phone.ime.required) " +
            "invalid='$($phone.ime.invalid)' live='$($phone.liveRegion.text)' " +
            "desc=$($phone.ime.description)")
        Write-Output ("[web-smoke] a11y-form sensitive required=$($sensitive.ime.required) " +
            "invalid=$($sensitive.ime.invalid) desc=$($sensitive.ime.description) " +
            "live='$($sensitive.liveRegion.text)' axLive='$($sensitive.axLiveRegion.text)' " +
            "mirror='$($sensitive.mirror.value)' group=$($sensitive.sensitiveGroup.role)/" +
            "$($sensitive.sensitiveGroup.sensitive) groupDesc='$($sensitive.sensitiveGroup.description)' " +
            "axGroupDesc='$($sensitive.axSensitiveGroup.description)' " +
            "errorConfigured=$([bool]$config.sensitiveErrorConfigured) " +
            "leak=$($sensitive.domSecretLeakCount)/$($sensitive.imeSecretLeakCount)/" +
            "$($sensitive.axSecretLeakCount)")
        Write-Output ("[web-smoke] a11y-form freshness tamper=$($freshnessTamper.ok) " +
            "removedIme=$($freshnessTamper.imeConnectedAfterRemove) " +
            "clearedLive='$($freshnessTamper.liveTextAfterClear)' " +
            "sameNode=$($freshnessNode.sameNode) connected=$($freshnessNode.connected) " +
            "active=$($freshnessRecovered.activeId)/$($freshnessNode.activeId) " +
            "activeSameNode=$($freshnessNode.activeSameNode) " +
            "parent=$($freshnessNode.parentTag) recoveredProxy=$($freshnessRecovered.proxyId) " +
            "live=$($freshnessNode.liveId)/$($freshnessNode.liveRole)/" +
            "$($freshnessNode.live)/$($freshnessNode.liveAtomic)/" +
            "parent=$($freshnessNode.liveParentId) recoveredLive='$($freshnessRecovered.liveText)' " +
            "recoverySameNode=$($freshnessRecovery.sameNode) " +
            "recoveryTargetSameNode=$($freshnessRecovery.observerTargetSameNode) " +
            "mainWrites=$emailIdleWrites->$freshnessTamperWrites " +
            "recoveryWrites=$freshnessRecoveredWrites->$freshnessIdleWrites " +
            "restore=$($freshnessRecovery.textMutations) " +
            "idleProxy=$freshnessIdleProxyId idleLive='$freshnessIdleLiveText'")
        Write-Output ("[web-smoke] a11y-form live-move tamper=$($freshnessLiveMove.tamper.ok) " +
            "from=$($freshnessLiveMove.tamper.beforeParentId)/" +
            "$($freshnessLiveMove.tamper.beforeParentTag) " +
            "movedParent=$($freshnessLiveMove.tamper.movedParentTag) " +
            "sameNode=$($freshnessLiveMove.node.sameNode) " +
            "parent=$($freshnessLiveMove.node.parentId)/$($freshnessLiveMove.node.parentTag) " +
            "direct=$($freshnessLiveMove.node.directChild) id=$($freshnessLiveMove.node.id)")
        Write-Output ("[web-smoke] a11y-form topology-recovery " +
            "sameContainer=$($topologyRecovery.node.sameContainer) " +
            "connected=$($topologyRecovery.node.containerConnected) " +
            "parent=$($topologyRecovery.node.containerParentTag) " +
            "sameContent=$($topologyRecovery.node.sameContent) " +
            "contentDirect=$($topologyRecovery.node.contentDirectChild) " +
            "impostorId='$($topologyRecovery.node.intruderId)' " +
            "wrappers=$($topologyRecovery.surface.wrapperCount) " +
            "wrapped=$($topologyRecovery.surface.allNodesWrapped)")
        Write-Output ("[web-smoke] a11y-form content-recovery " +
            "sameContainer=$($contentRecovery.node.sameContainer) " +
            "sameContent=$($contentRecovery.node.sameContent) " +
            "connected=$($contentRecovery.node.contentConnected) " +
            "contentDirect=$($contentRecovery.node.contentDirectChild) " +
            "wrappers=$($contentRecovery.surface.wrapperCount) " +
            "wrapped=$($contentRecovery.surface.allNodesWrapped) " +
            "click=$($contentRecovery.click.activeId)/" +
            "$($contentRecovery.click.target)/$($contentRecovery.click.rowSelected)")
        Write-Output ("[web-smoke] a11y-form reconcile " +
            "seed=$($reconcileSeed.ok) emailSame=" +
            "$($reconcileEmail.emailSameNode)/$($reconcilePhone.emailSameNode) " +
            "emailFocused=$($reconcileEmail.emailFocused)->" +
            "'$($reconcilePhone.emailFocused)' tableSame=" +
            "$($reconcileRowClick.tableSameNode)/$($reconcilePhone.tableSameNode) " +
            "row0Same=$($reconcileRowClick.row0SameNode) row1Same=" +
            "$($reconcileRowClick.row1SameNode) selected=" +
            "$($reconcileSeed.row0Selected)->$($reconcileRowClick.row0Selected)/" +
            "$($reconcileRowClick.row1Selected) phoneFocused=" +
            "$($reconcilePhone.phoneFocused) childRemoved=" +
            "$($reconcileChildTamper.nodeCountAfter) childSame=" +
            "$($reconcileChild.row2SameNode) childOrder=" +
            "$($reconcileChild.orderRestored) active=" +
            "$($reconcileChildSurface.activeId)")
        Write-Output ("[web-smoke] a11y-form ime-replacement sameOld=$($imeReplacement.node.sameOldNode) " +
            "oldConnected=$($imeReplacement.node.oldConnected) " +
            "oldWasFocused=$($imeReplacement.tamper.oldWasFocused) " +
            "activeOld=$($imeReplacement.node.activeIsOldNode) " +
            "activeId=$($imeReplacement.node.activeId) " +
            "owner=$($imeReplacement.node.currentOwner) " +
            "impostorId='$($imeReplacement.node.impostorId)' " +
            "proxy=$($imeReplacement.surface.proxyId) " +
            "typed='$($imeReplacement.beforeText)'->'$($imeReplacement.typedText)' " +
            "focused=$($imeReplacement.typedFocused)")

        if ($initial.role -ne 'application' -or
            -not [bool]$initial.axApplication -or
            [string]$initial.axApplicationName -ne 'Y901 application') {
            Write-Output ("[web-smoke] FAIL: a11y-form 的 application 容器/Chrome AX 名字不对：" +
                "role=$($initial.role) ax=$($initial.axApplication)/$($initial.axApplicationName)")
            $fail++
        }
        if ([int]$initial.mirror.contentWrapperCount -ne 1 -or
            [int]$initial.mirror.wrappedNodeCount -ne [int]$initial.count -or
            [int]$initial.mirror.nodesOutsideWrapper -ne 0 -or
            -not [bool]$initial.mirror.allNodesWrapped) {
            Write-Output ("[web-smoke] FAIL: role=none 包装层破坏或遗漏镜像节点：" +
                "wrapper=$($initial.mirror.contentWrapperCount) " +
                "wrapped=$($initial.mirror.wrappedNodeCount)/$($initial.count) " +
                "outside=$($initial.mirror.nodesOutsideWrapper)")
            $fail++
        }
        if ([int]$initial.htmlIdCount -ne [int]$initial.count -or
            [int]$initial.uniqueHtmlIdCount -ne [int]$initial.count -or
            [int]$initial.roles.textbox -ne 3 -or
            [int]$initial.roles.group -lt 3 -or
            [int]$initial.roles.table -lt 1 -or
            [int]$initial.roles.cell -lt 6) {
            Write-Output ("[web-smoke] FAIL: a11y-form 的语义节点数量/角色不对：" +
                "nodes=$($initial.count) ids=$($initial.htmlIdCount)/" +
                "$($initial.uniqueHtmlIdCount) roles=$($initial.roles | ConvertTo-Json -Compress)")
            $fail++
        }
        if ([string]$initial.nodes.email.role -ne 'group' -or
            [string]$initial.nodes.emailInput.role -ne 'textbox' -or
            [string]$initial.nodes.emailInput.label -ne '邮箱' -or
            [string]$initial.nodes.phoneInput.label -ne '电话' -or
            [string]$initial.nodes.sensitiveInput.label -ne '敏感密码' -or
            [bool]$initial.nodes.sensitiveInput.sensitive -ne $true -or
            [string]$initial.nodes.sensitiveGroup.role -ne 'group' -or
            [string]$initial.nodes.sensitiveGroup.description -ne $sensitivePlaceholder -or
            [string]$initial.nodes.table.role -ne 'table' -or
            [string]$initial.nodes.table.label -ne '校验结果' -or
            [string]$initial.nodes.activeCell.role -ne 'cell' -or
            [string]$initial.nodes.activeCell.domId -ne $activeCellDomId) {
            Write-Output ("[web-smoke] FAIL: a11y-form 的关键语义节点角色/名字/活动格不对：" +
                ($initial.nodes | ConvertTo-Json -Compress))
            $fail++
        }
        if ([int]$initial.activeDescendantCount -lt 1 -or
            -not [bool]$initial.activeDescendantValid -or
            [string]$initial.activeDescendants[0].target -ne $activeCellDomId) {
            Write-Output ("[web-smoke] FAIL: a11y-form 的 aria-activedescendant 缺失或目标不对：" +
                "count=$($initial.activeDescendantCount) valid=$($initial.activeDescendantValid) " +
                "target=$(@($initial.activeDescendants)[0].target) expected=$activeCellDomId")
            $fail++
        }
        if ([string]$initial.axActiveDescendant.property -ne 'activedescendant' -or
            [string]$initial.axActiveDescendant.type -ne 'idref' -or
            [string]$initial.axActiveDescendant.relatedNodes[0].idref -ne $activeCellDomId -or
            [int]$initial.axActiveDescendant.relatedNodes[0].backendDOMNodeId -le 0 -or
            [string]$initial.axActiveDescendant.relatedNodes[0].role -ne 'cell') {
            Write-Output ("[web-smoke] FAIL: a11y-form 的 Chrome AX activedescendant 关系不对：" +
                ($initial.axActiveDescendant | ConvertTo-Json -Compress))
            $fail++
        }
        if (-not (@($initial.axTextboxNames) -contains '邮箱') -or
            -not (@($initial.axTextboxNames) -contains '电话') -or
            -not (@($initial.axTextboxNames) -contains '敏感密码') -or
            [string]$initial.axSensitiveGroup.role -ne 'group' -or
            [string]$initial.axSensitiveGroup.description -ne $sensitivePlaceholder -or
            [int]$initial.axSensitiveGroup.backendDOMNodeId -le 0 -or
            [string]$initial.axTable.name -ne '校验结果' -or
            [int]$initial.axCellCount -lt 6 -or
            [int]$initial.axRoleCounts.application -lt 1 -or
            [int]$initial.axRoleCounts.textbox -lt 4) {
            Write-Output ("[web-smoke] FAIL: a11y-form 的 Chrome AX 语义节点不足：" +
                "textboxes=$(@($initial.axTextboxNames) -join ',') " +
                "table=$($initial.axTable.name) cells=$($initial.axCellCount) " +
                "roles=$($initial.axRoleCounts | ConvertTo-Json -Compress)")
            $fail++
        }
        if ($liveRegionBackendId -le 0 -or $sensitiveGroupBackendId -le 0 -or
            [int]$initial.domSecretLeakCount -ne 0 -or
            [int]$initial.imeSecretLeakCount -ne 0 -or
            [int]$initial.axSecretLeakCount -ne 0) {
            Write-Output ("[web-smoke] FAIL: a11y-form 的 live/group backend id 或初始敏感文案泄漏：" +
                "backend=$liveRegionBackendId/$sensitiveGroupBackendId " +
                "leak=$($initial.domSecretLeakCount)/$($initial.imeSecretLeakCount)/" +
                "$($initial.axSecretLeakCount) group='$sensitiveGroupId'")
            $fail++
        }
        if (-not [bool]$reconcileSeed.ok -or
            [string]$reconcileSeed.emailFocused -ne '' -or
            [string]$reconcileSeed.row0Selected -ne 'true' -or
            -not [bool]$reconcileEmail.emailSameNode -or
            -not [bool]$reconcileEmail.emailConnected -or
            -not [bool]$reconcileEmail.emailParentSame -or
            [string]$reconcileEmail.emailFocused -ne 'true' -or
            -not [bool]$reconcileEmail.tableSameNode -or
            -not [bool]$reconcileEmail.row0SameNode -or
            [string]$reconcileEmail.emailRole -ne 'textbox' -or
            [string]$reconcileEmail.emailId -ne $config.emailId -or
            -not [bool]$reconcileRowClick.tableSameNode -or
            -not [bool]$reconcileRowClick.row0SameNode -or
            -not [bool]$reconcileRowClick.row1SameNode -or
            -not [bool]$reconcileRowClick.row0Connected -or
            -not [bool]$reconcileRowClick.row1Connected -or
            [string]$reconcileRowClick.row0Selected -ne 'false' -or
            [string]$reconcileRowClick.row1Selected -ne 'true' -or
            [string]$reconcileRowClick.row0Role -ne 'row' -or
            [string]$reconcileRowClick.row1Role -ne 'row' -or
            -not [bool]$reconcilePhone.emailSameNode -or
            -not [bool]$reconcilePhone.emailConnected -or
            -not [bool]$reconcilePhone.emailParentSame -or
            [string]$reconcilePhone.emailFocused -ne '' -or
            -not [bool]$reconcilePhone.tableSameNode -or
            -not [bool]$reconcilePhone.row0SameNode -or
            [string]$reconcilePhone.phoneFocused -ne 'true' -or
            -not [bool]$reconcileChildTamper.ok -or
            [bool]$reconcileChildTamper.row2ConnectedAfterRemove -or
            [int]$reconcileChildTamper.nodeCountAfter -ge [int]$initial.count -or
            -not [bool]$reconcileChild.row2SameNode -or
            -not [bool]$reconcileChild.row2Connected -or
            -not [bool]$reconcileChild.row2ParentSame -or
            -not [bool]$reconcileChild.tableSameNode -or
            -not [bool]$reconcileChild.orderRestored -or
            [int]$reconcileChildSurface.count -ne [int]$initial.count -or
            [string]$reconcileChildSurface.activeId -ne 'y901-ime' -or
            (@($reconcileChild.order) -join ',') -ne
                (@($reconcileChild.expectedOrder) -join ',')) {
            Write-Output ("[web-smoke] FAIL: ARIA 节点在语义变化后没有保持同一 DOM 身份/属性清理：" +
                "seed=$($reconcileSeed | ConvertTo-Json -Compress) " +
                "email=$($reconcileEmail | ConvertTo-Json -Compress) " +
                "rowClick=$($reconcileRowClick | ConvertTo-Json -Compress) " +
                "phone=$($reconcilePhone | ConvertTo-Json -Compress) " +
                "childTamper=$($reconcileChildTamper | ConvertTo-Json -Compress) " +
                "child=$($reconcileChild | ConvertTo-Json -Compress)")
            $fail++
        }
        if ($email.ime.proxyId -ne $config.emailId -or
            [string]$email.ime.required -ne 'true' -or
            [string]$email.ime.invalid -ne 'true' -or
            [string]$email.mirror.required -ne 'true' -or
            [string]$email.mirror.invalid -ne 'true' -or
            [bool]$email.axMirror.required -ne $true -or
            [bool]$email.axMirror.invalid -ne $true -or
            [bool]$email.axFocus.required -ne $true -or
            [bool]$email.axFocus.invalid -ne $true) {
            Write-Output ("[web-smoke] FAIL: 邮箱 required/invalid 没有同步到 IME/AX：" +
                "ime=$($email.ime.required)/$($email.ime.invalid) " +
                "mirror=$($email.mirror.required)/$($email.mirror.invalid) " +
                "axMirror=$($email.axMirror.required)/$($email.axMirror.invalid) " +
                "axFocus=$($email.axFocus.required)/$($email.axFocus.invalid)")
            $fail++
        }
        if ([string]$email.liveRegion.role -ne 'alert' -or
            [string]$email.liveRegion.live -ne 'assertive' -or
            [string]$email.liveRegion.atomic -ne 'true' -or
            [string]$email.liveRegion.text -ne $emailAnnouncement -or
            [int]$email.liveRegion.count -ne 1 -or
            [string]$email.liveRegion.id -ne $expectedLiveRegionId -or
            -not [bool]$email.liveRegion.visuallyHidden -or
            -not [bool]$email.liveRegion.directChild -or
            [bool]$email.liveRegion.insideContentWrapper -or
            -not [bool]$email.axLiveRegion.matched -or
            [int]$email.axLiveRegion.count -ne 1 -or
            [int]$email.axLiveRegion.backendDOMNodeId -ne $liveRegionBackendId -or
            [int]$email.axLiveRegion.expectedBackendDOMNodeId -ne $liveRegionBackendId -or
            [string]$email.axLiveRegion.role -ne 'alert' -or
            [string]$email.axLiveRegion.live -ne 'assertive' -or
            -not [bool]$email.axLiveRegion.atomic -or
            [string]$email.axLiveRegion.text -ne $emailAnnouncement) {
            Write-Output ("[web-smoke] FAIL: 邮箱 alert live region 属性/文本/AX 不对：" +
                "dom=$($email.liveRegion | ConvertTo-Json -Compress) " +
                "ax=$($email.axLiveRegion | ConvertTo-Json -Compress)")
            $fail++
        }
        if ($emailWrites -lt 1 -or $emailIdleWrites -ne $emailWrites) {
            Write-Output ("[web-smoke] FAIL: 邮箱公告被重复帧重写：writes=" +
                "$emailWrites->$emailIdleWrites live='$($emailIdle.liveRegion.text)'")
            $fail++
        }
        if (-not [bool]$freshnessTamper.ok -or
            [bool]$freshnessTamper.imeConnectedAfterRemove -or
            [string]$freshnessTamper.liveTextAfterClear -ne '' -or
            [int]$freshnessTamper.removedProxyAttrs -ne 6 -or
            -not [bool]$freshnessNode.sameNode -or
            -not [bool]$freshnessNode.activeSameNode -or
            [string]$freshnessNode.activeId -ne 'y901-ime' -or
            -not [bool]$freshnessNode.connected -or
            [string]$freshnessNode.parentTag -ne 'BODY' -or
            [string]$freshnessNode.proxyId -ne $config.emailId -or
            [string]$freshnessNode.label -ne $config.emailLabel -or
            [string]$freshnessNode.required -ne 'true' -or
            [string]$freshnessNode.invalid -ne 'true' -or
            [string]$freshnessNode.roleDescription -ne '' -or
            [string]$freshnessNode.liveId -ne $expectedLiveRegionId -or
            [string]$freshnessNode.liveRole -ne 'alert' -or
            [string]$freshnessNode.live -ne 'assertive' -or
            [string]$freshnessNode.liveAtomic -ne 'true' -or
            [string]$freshnessNode.liveText -ne $emailAnnouncement -or
            [string]$freshnessNode.liveParentId -ne 'y901-a11y' -or
            [string]$freshnessNode.liveParentTag -ne 'DIV' -or
            -not [bool]$freshnessNode.liveDirectChild -or
            [string]$freshnessRecovered.activeId -ne 'y901-ime' -or
            [string]$freshnessRecovered.proxyId -ne $config.emailId -or
            [string]$freshnessRecovered.required -ne 'true' -or
            [string]$freshnessRecovered.invalid -ne 'true' -or
            [string]$freshnessRecovered.roleDescription -ne '' -or
            [string]$freshnessRecovered.liveId -ne $expectedLiveRegionId -or
            [string]$freshnessRecovered.liveRole -ne 'alert' -or
            [string]$freshnessRecovered.live -ne 'assertive' -or
            [string]$freshnessRecovered.liveAtomic -ne 'true' -or
            -not [bool]$freshnessRecovered.liveDirectChild -or
            [string]$freshnessRecovered.liveText -ne $emailAnnouncement -or
            -not [bool]$freshnessRecovery.sameNode -or
            -not [bool]$freshnessRecovery.observerTargetSameNode -or
            -not [bool]$freshnessRecovery.targetConnected -or
            [string]$freshnessRecovery.targetId -ne $expectedLiveRegionId -or
            [string]$freshnessRecovery.targetText -ne $emailAnnouncement -or
            [string]$freshnessRecovery.liveText -ne $emailAnnouncement -or
            [int]$freshnessRecovery.textMutations -ne 1 -or
            -not [bool]$freshnessRecoveredObserver.targetSameNode -or
            -not [bool]$freshnessRecoveredObserver.targetConnected -or
            -not [bool]$freshnessIdleObserver.targetSameNode -or
            -not [bool]$freshnessIdleObserver.targetConnected -or
            -not [bool]$freshnessIdleRecovery.sameNode -or
            -not [bool]$freshnessIdleRecovery.observerTargetSameNode -or
            -not [bool]$freshnessIdleRecovery.targetConnected -or
            [int]$freshnessIdleRecovery.textMutations -ne 1 -or
            $freshnessIdleWrites -ne 1 -or
            [string]$freshnessIdleLiveText -ne $emailAnnouncement -or
            [string]$freshnessIdleProxyId -ne $config.emailId) {
            Write-Output ("[web-smoke] FAIL: 语义不变帧没有恢复/去重外部篡改的焦点代理与 live region：" +
                "tamper=$($freshnessTamper | ConvertTo-Json -Compress) " +
                "node=$($freshnessNode | ConvertTo-Json -Compress) " +
                "recovered=$($freshnessRecovered | ConvertTo-Json -Compress) " +
                "recovery=$($freshnessRecovery | ConvertTo-Json -Compress) " +
                "mainWrites=$emailIdleWrites->$freshnessTamperWrites " +
                "recoveryWrites=$freshnessRecoveredWrites->$freshnessIdleWrites " +
                "idle='$freshnessIdleLiveText'/$freshnessIdleProxyId")
            $fail++
        }
        if (-not [bool]$freshnessLiveMove.tamper.ok -or
            [string]$freshnessLiveMove.tamper.beforeParentId -ne 'y901-a11y' -or
            [string]$freshnessLiveMove.tamper.beforeParentTag -ne 'DIV' -or
            [bool]$freshnessLiveMove.tamper.movedDirectChild -or
            -not [bool]$freshnessLiveMove.node.sameNode -or
            -not [bool]$freshnessLiveMove.node.connected -or
            [string]$freshnessLiveMove.node.parentId -ne 'y901-a11y' -or
            [string]$freshnessLiveMove.node.parentTag -ne 'DIV' -or
            -not [bool]$freshnessLiveMove.node.directChild -or
            [string]$freshnessLiveMove.node.id -ne $expectedLiveRegionId -or
            [string]$freshnessLiveMove.node.role -ne 'alert' -or
            [string]$freshnessLiveMove.node.live -ne 'assertive' -or
            [string]$freshnessLiveMove.node.atomic -ne 'true' -or
            [string]$freshnessLiveMove.node.text -ne $emailAnnouncement -or
            [string]$freshnessLiveMove.recoveredId -ne $expectedLiveRegionId -or
            -not [bool]$freshnessLiveMove.recoveredDirectChild -or
            [string]$freshnessLiveMove.recoveredText -ne $emailAnnouncement) {
            Write-Output ("[web-smoke] FAIL: 被移到 body 的 live region 没有回到实例 container：" +
                "move=$($freshnessLiveMove | ConvertTo-Json -Compress)")
            $fail++
        }
        if (-not [bool]$topologyRecovery.tamper.ok -or
            [bool]$topologyRecovery.tamper.containerConnectedAfterRemove -or
            [string]$topologyRecovery.tamper.intruderId -ne 'y901-a11y' -or
            -not [bool]$topologyRecovery.node.sameContainer -or
            -not [bool]$topologyRecovery.node.containerConnected -or
            [string]$topologyRecovery.node.containerParentTag -ne 'BODY' -or
            -not [bool]$topologyRecovery.node.sameContent -or
            -not [bool]$topologyRecovery.node.contentDirectChild -or
            [int]$topologyRecovery.node.contentNodeCount -le 0 -or
            [string]$topologyRecovery.node.intruderId -ne '' -or
            [int]$topologyRecovery.surface.count -le 0 -or
            [int]$topologyRecovery.surface.wrapperCount -ne 1 -or
            -not [bool]$topologyRecovery.surface.allNodesWrapped) {
            Write-Output ("[web-smoke] FAIL: ARIA 容器被整体替换后没有恢复缓存节点/拓扑：" +
                "tamper=$($topologyRecovery.tamper | ConvertTo-Json -Compress) " +
                "node=$($topologyRecovery.node | ConvertTo-Json -Compress) " +
                "surface=$($topologyRecovery.surface | ConvertTo-Json -Compress)")
            $fail++
        }
        if (-not [bool]$contentRecovery.tamper.ok -or
            [bool]$contentRecovery.tamper.contentConnectedAfterRemove -or
            [int]$contentRecovery.tamper.nodeCountBefore -le 0 -or
            -not [bool]$contentRecovery.node.sameContainer -or
            -not [bool]$contentRecovery.node.sameContent -or
            -not [bool]$contentRecovery.node.contentConnected -or
            -not [bool]$contentRecovery.node.contentDirectChild -or
            [int]$contentRecovery.node.contentNodeCount -le 0 -or
            [int]$contentRecovery.surface.count -le 0 -or
            [int]$contentRecovery.surface.wrapperCount -ne 1 -or
            -not [bool]$contentRecovery.surface.allNodesWrapped -or
            [string]$contentRecovery.click.activeId -ne 'y901-ime' -or
            [string]$contentRecovery.click.target -ne 'y901-a11y-form-summary_u23_r1c0' -or
            -not [bool]$contentRecovery.click.rowSelected) {
            Write-Output ("[web-smoke] FAIL: 删除 ARIA 内容层后没有复用同一 wrapper/" +
                "恢复委托 click：tamper=$($contentRecovery.tamper | ConvertTo-Json -Compress) " +
                "node=$($contentRecovery.node | ConvertTo-Json -Compress) " +
                "surface=$($contentRecovery.surface | ConvertTo-Json -Compress) " +
                "click=$($contentRecovery.click | ConvertTo-Json -Compress)")
            $fail++
        }
        if (-not [bool]$imeReplacement.tamper.ok -or
            -not [bool]$imeReplacement.tamper.oldWasFocused -or
            [bool]$imeReplacement.tamper.oldConnectedAfterRemove -or
            -not [bool]$imeReplacement.node.sameOldNode -or
            -not [bool]$imeReplacement.node.oldConnected -or
            [string]$imeReplacement.node.currentParentTag -ne 'BODY' -or
            [string]$imeReplacement.node.currentProxyId -ne $config.phoneId -or
            [string]::IsNullOrWhiteSpace([string]$imeReplacement.node.currentOwner) -or
            -not [bool]$imeReplacement.node.activeIsOldNode -or
            [string]$imeReplacement.node.activeId -ne 'y901-ime' -or
            [string]$imeReplacement.node.impostorId -ne '' -or
            [bool]$imeReplacement.node.impostorHasReservedId -or
            [string]$imeReplacement.surface.proxyId -ne $config.phoneId -or
            [string]$imeReplacement.typedText -ne "$([string]$imeReplacement.beforeText)9" -or
            -not [bool]$imeReplacement.typedFocused) {
            Write-Output ("[web-smoke] FAIL: 同 id IME 抢占/缓存节点恢复/直接键入失败：" +
                "tamper=$($imeReplacement.tamper | ConvertTo-Json -Compress) " +
                "node=$($imeReplacement.node | ConvertTo-Json -Compress) " +
                "surface=$($imeReplacement.surface | ConvertTo-Json -Compress) " +
                "typed='$($imeReplacement.beforeText)'->'$($imeReplacement.typedText)' " +
                "focused=$($imeReplacement.typedFocused)")
            $fail++
        }
        if ($email.activeId -ne 'y901-ime' -or
            [int]$email.focusedCount -ne 1 -or
            [string]$email.focusedIds[0] -ne $config.emailId -or
            -not [bool]$email.axFocusedIsIme -or
            [bool]$email.axMirrorFocused -or
            -not (@($email.observer.records | Where-Object {
                [string]$_.activeId -ne 'y901-ime'
            }).Count -eq 0)) {
            Write-Output ("[web-smoke] FAIL: 邮箱焦点被 live region/镜像抢走：" +
                "active=$($email.activeId) focused=$(@($email.focusedIds) -join ',') " +
                "axIme=$($email.axFocusedIsIme) axMirrorFocused=$($email.axMirrorFocused) " +
                "records=$($email.observer.records | ConvertTo-Json -Compress)")
            $fail++
        }
        if ([string]$phone.ime.proxyId -ne $config.phoneId -or
            [string]$phone.ime.required -ne 'true' -or
            [string]$phone.ime.invalid -ne '' -or
            [string]$phone.liveRegion.text -ne '' -or
            [string]$phone.mirror.invalid -ne '' -or
            [bool]$phone.axMirror.invalid) {
            Write-Output ("[web-smoke] FAIL: 切到有效电话字段后 invalid/live region 未清除：" +
                "ime=$($phone.ime.required)/$($phone.ime.invalid) " +
                "mirror=$($phone.mirror.required)/$($phone.mirror.invalid) " +
                "live='$($phone.liveRegion.text)'")
            $fail++
        }
        if ([string]$phone.ime.description -notlike "*$($config.phoneValue)*" -or
            $phone.activeId -ne 'y901-ime' -or
            -not [bool]$phone.axFocusedIsIme -or
            [bool]$phone.axMirrorFocused) {
            Write-Output ("[web-smoke] FAIL: 电话焦点代理/AX 焦点不对：" +
                "active=$($phone.activeId) desc=$($phone.ime.description) " +
                "axIme=$($phone.axFocusedIsIme) axMirrorFocused=$($phone.axMirrorFocused)")
            $fail++
        }
        if ($phoneWrites -le $emailIdleWrites -or
            $phoneIdleWrites -ne $phoneWrites) {
            Write-Output ("[web-smoke] FAIL: live region 清空/空闲去重不对：writes=" +
                "$emailIdleWrites->$phoneWrites->$phoneIdleWrites")
            $fail++
        }
        if ([string]$emailAgain.ime.invalid -ne 'true' -or
            [string]$emailAgain.liveRegion.text -ne $emailAnnouncement -or
            $emailAgainWrites -le $phoneIdleWrites -or
            $emailAgain.activeId -ne 'y901-ime' -or
            -not [bool]$emailAgain.axFocusedIsIme -or
            [bool]$emailAgain.axMirrorFocused) {
            Write-Output ("[web-smoke] FAIL: 再次聚焦 invalid 字段没有重新公告或焦点异常：" +
                "invalid=$($emailAgain.ime.invalid) live='$($emailAgain.liveRegion.text)' " +
                "writes=$phoneIdleWrites->$emailAgainWrites active=$($emailAgain.activeId)")
            $fail++
        }
        if ([string]$sensitive.ime.proxyId -ne $config.sensitiveId -or
            [string]$sensitive.ime.required -ne 'true' -or
            [string]$sensitive.ime.invalid -ne 'true' -or
            [string]$sensitive.liveRegion.text -ne $genericAnnouncement -or
            [string]$sensitive.axLiveRegion.text -ne $genericAnnouncement -or
            [string]$sensitive.mirror.value -ne '敏感内容已隐藏' -or
            [string]$sensitive.axMirror.value -ne '敏感内容已隐藏' -or
            [string]$sensitive.sensitiveGroup.role -ne 'group' -or
            [string]$sensitive.sensitiveGroup.description -ne $sensitivePlaceholder -or
            [string]$sensitive.axSensitiveGroup.role -ne 'group' -or
            [string]$sensitive.axSensitiveGroup.description -ne $sensitivePlaceholder -or
            [int]$sensitive.axSensitiveGroup.backendDOMNodeId -le 0 -or
            $sensitive.observer.textMutations -le $emailAgainWrites -or
            $sensitive.activeId -ne 'y901-ime' -or
            -not [bool]$sensitive.axFocusedIsIme -or
            [bool]$sensitive.axMirrorFocused) {
            Write-Output ("[web-smoke] FAIL: 敏感字段 invalid/通用公告/焦点代理不对：" +
                "ime=$($sensitive.ime.required)/$($sensitive.ime.invalid) " +
                "live='$($sensitive.liveRegion.text)' axLive='$($sensitive.axLiveRegion.text)' " +
                "mirror='$($sensitive.mirror.value)' active=$($sensitive.activeId) " +
                "writes=$emailAgainWrites->$($sensitive.observer.textMutations)")
            $fail++
        }
        if ([int]$sensitive.domSecretLeakCount -ne 0 -or
            [int]$sensitive.imeSecretLeakCount -ne 0 -or
            [int]$sensitive.axSecretLeakCount -ne 0) {
            Write-Output ("[web-smoke] FAIL: 敏感明文泄漏到隐藏 DOM/AX/live region：" +
                "leak=$($sensitive.domSecretLeakCount)/$($sensitive.imeSecretLeakCount)/" +
                "$($sensitive.axSecretLeakCount) " +
                "live='$($sensitive.liveRegion.text)' axLive='$($sensitive.axLiveRegion.text)'")
            $fail++
        }
        if (-not [bool]$imeReplacement.tamper.ok -or
            [bool]$imeReplacement.tamper.oldConnectedAfterRemove -or
            [string]$imeReplacement.tamper.impostorId -ne 'y901-ime' -or
            -not [bool]$imeReplacement.node.sameOldNode -or
            -not [bool]$imeReplacement.node.oldConnected -or
            [string]$imeReplacement.node.currentParentTag -ne 'BODY' -or
            [string]$imeReplacement.node.currentProxyId -ne $config.phoneId -or
            [bool]$imeReplacement.node.impostorHasReservedId -or
            [string]$imeReplacement.node.impostorId -ne '' -or
            [string]$imeReplacement.surface.proxyId -ne $config.phoneId -or
            [string]$imeReplacement.surface.required -ne 'true' -or
            [string]$imeReplacement.surface.invalid -ne '' -or
            [string]$imeReplacement.surface.liveText -ne '' -or
            -not [bool]$imeReplacement.typedFocused -or
            [string]$imeReplacement.typedText -ne
                ("{0}9" -f [string]$imeReplacement.beforeText)) {
            Write-Output ("[web-smoke] FAIL: 同 id IME 替换没有复用旧节点/监听器：" +
                "replacement=$($imeReplacement | ConvertTo-Json -Compress)")
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 8c) 同 id IME 预置节点：安装事务回滚 + 同实例重试 ----
    Write-Output '==> ime-impostor.html（安装事务 / 同 id 抢占拒绝 / 重试）'
    try {
        $impostorUrl = "http://127.0.0.1:$port/ime-impostor.html"
        $probe = Invoke-CdpProbe -Name 'ime-impostor' -Url $impostorUrl `
            -UrlFragment 'ime-impostor.html' -Scale '1' -Mode 'ime-impostor' `
            -TimeoutMs 30000

        $initial = $probe.initial
        $firstStart = $probe.firstStart
        $failedState = $probe.failedState
        $removal = $probe.removal
        $retry = $probe.retry
        $recovered = $probe.recovered
        $typing = $probe.typing
        $final = $probe.final
        $impostorProblem = ''

        if (-not [bool]$probe.fixture.ready -or
            -not [bool]$probe.fixture.hasPageIme) {
            $impostorProblem = "夹具未就绪：$($probe.fixture | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$initial.ok -or
            -not [bool]$initial.pageFocused -or
            [string]$initial.pageId -ne 'y901-ime' -or
            [string]$initial.pageOwner -ne 'page-owned-901' -or
            [string]$initial.pageOwned -ne 'true' -or
            [int]$initial.runtimeCount -ne 0) {
            $impostorProblem = "初始页面 IME 状态不对：$($initial | ConvertTo-Json -Compress)"
        } elseif ([string]$firstStart.phase -ne 'ready' -or
            [bool]$firstStart.ok -or
            [string]$firstStart.error -notmatch 'IME') {
            $impostorProblem = "同 id IME 首次安装没有明确失败：$($firstStart | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$failedState.oldNodePreserved -or
            -not [bool]$failedState.originalConnected -or
            -not [bool]$failedState.activeSameOriginal -or
            [int]$failedState.runtimeCount -ne 0 -or
            [bool]$failedState.ariaPresent -or
            [int]$failedState.imeIdCount -ne 1 -or
            [string]$failedState.currentId -ne [string]$initial.pageId -or
            [string]$failedState.currentOwner -ne [string]$initial.pageOwner -or
            [string]$failedState.currentPageOwned -ne [string]$initial.pageOwned) {
            $impostorProblem = "失败安装没有保留页面 IME：$($failedState | ConvertTo-Json -Compress)"
        } elseif ([bool]$failedState.treeAvailable -or
            [string]$failedState.treeError -notmatch '尚未启动|runtime' -or
            [string]$failedState.clipboard -ne [string]$initial.clipboard) {
            $impostorProblem = "失败安装仍暴露语义树或剪贴板：$($failedState | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$removal.ok -or
            [bool]$removal.connectedAfterRemove -or
            [string]$removal.idAfterRemove -ne [string]$initial.pageId -or
            [string]$removal.ownerAfterRemove -ne [string]$initial.pageOwner) {
            $impostorProblem = "删除页面 IME 抢占节点失败：$($removal | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$retry.ok) {
            $impostorProblem = "删除抢占节点后同一实例重试失败：$($retry | ConvertTo-Json -Compress)"
        } elseif ([int]$recovered.runtimeCount -ne 1 -or
            [string]$recovered.runtimes[0].runtimeId -ne 'default' -or
            [string]$recovered.runtimes[0].canvasId -ne 'y901-canvas') {
            $impostorProblem = "重试后的 runtime 注册状态不对：$($recovered | ConvertTo-Json -Compress)"
        } elseif ([bool]$recovered.oldNodeConnected -or
            [string]$recovered.oldNodeId -ne [string]$initial.pageId -or
            [string]$recovered.oldNodeOwner -ne [string]$initial.pageOwner) {
            $impostorProblem = "删除后的页面 IME 不应复活或丢失原属性：$($recovered | ConvertTo-Json -Compress)"
        } elseif ([bool]$recovered.currentSameOriginal -or
            -not [bool]$recovered.currentConnected -or
            [string]$recovered.currentId -ne 'y901-ime' -or
            [string]::IsNullOrWhiteSpace([string]$recovered.currentOwner) -or
            [string]$recovered.currentOwner -eq [string]$initial.pageOwner -or
            [string]$recovered.currentPageOwned -ne '') {
            $impostorProblem = "重试后的 IME 所有权不对：$($recovered | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$recovered.ariaPresent -or
            [int]$recovered.ariaNodeCount -le 0 -or
            -not [bool]$recovered.treeAvailable -or
            [string]$recovered.clipboard -ne [string]$initial.clipboard) {
            $impostorProblem = "重试后的 ARIA/语义树/剪贴板状态不对：$($recovered | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$typing.activeSameCurrent -or
            [string]$typing.activeId -ne 'y901-ime' -or
            [string]$typing.after -ne ("{0}7" -f [string]$typing.before)) {
            $impostorProblem = "重试后的真实键盘输入失败：$($typing | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$final.activeSameCurrent -or
            [bool]$final.activeSameOriginal -or
            [string]$final.ariaProxyId -ne 'form.phone.input' -or
            [int]$final.ariaNodeCount -le 0 -or
            -not [bool]$final.treeAvailable -or
            [string]$final.currentOwner -ne [string]$typing.owner) {
            $impostorProblem = "重试后的最终焦点/ARIA 代理不对：$($final | ConvertTo-Json -Compress)"
        }

        if ($impostorProblem) {
            Write-Output "[web-smoke] FAIL: $impostorProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] IME 安装事务实测 reject='$($firstStart.error)' " +
                "runtime=$($failedState.runtimeCount) aria=$($failedState.ariaPresent) " +
                "old-focus=$($failedState.activeSameOriginal) retry=OK " +
                "owner=$($initial.pageOwner)->$($recovered.currentOwner) " +
                "typed='$($typing.before)'->'$($typing.after)' " +
                "aria-nodes=$($final.ariaNodeCount)")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 9) Tab / Shift+Tab：框架内焦点遍历，不让浏览器把焦点带离 IME 桥 ----
    Write-Output '==> a11y.html（Tab / Shift+Tab 焦点遍历）'
    try {
        $a11yUrl = "http://127.0.0.1:$port/a11y.html"
        $probe = Invoke-CdpProbe -Name 'tab' -Url $a11yUrl `
            -UrlFragment 'a11y.html' -Scale '1' -Mode 'tab'
        $initialFocus = @($probe.initialFocus | ForEach-Object { [string]$_ })
        $initialActiveId = [string]$probe.initialActiveId
        $steps = @($probe.steps)
        $expectedIds = @('pass-in', 'port-in', 'secret-note', 'port-in')
        $expectedLabels = @('密码', '端口', '敏感备注', '端口')
        $expectedValues = @('', '8080', '', '8080')
        $expectedShift = @($false, $false, $false, $true)
        Write-Output ("[web-smoke] Tab 起点 focus=$($initialFocus -join ',') " +
            "active=$initialActiveId")
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] Tab step id=$([string]$step.id) " +
                "shift=$([bool]$step.shift) active=$([string]$step.activeId) " +
                "mirror=$(@($step.focusedIds) -join ',') " +
                "ime=$([string]$step.imeLabel)/'$([string]$step.imeDescription)' " +
                "AX=$([string]$step.axFocus.name)/'$([string]$step.axFocus.value)'")
        }

        $tabProblem = ''
        if (($initialFocus -join ',') -ne 'user-in' -or $initialActiveId -ne 'y901-ime') {
            $tabProblem = "起点应为 user-in / y901-ime，实际 $($initialFocus -join ',') / $initialActiveId"
        } elseif ($steps.Count -ne $expectedIds.Count) {
            $tabProblem = "Tab 步骤数应为 $($expectedIds.Count)，实际 $($steps.Count)"
        } else {
            for ($i = 0; $i -lt $steps.Count; $i++) {
                $step = $steps[$i]
                $id = [string]$step.id
                $label = [string]$step.imeLabel
                $description = [string]$step.imeDescription
                $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
                $axName = [string]$step.axFocus.name
                $axValue = [string]$step.axFocus.value
                $axDescription = [string]$step.axFocus.description
                if ($id -ne $expectedIds[$i]) {
                    $tabProblem = "第 $($i + 1) 步应到 $($expectedIds[$i])，实际 $id"
                } elseif ([bool]$step.shift -ne [bool]$expectedShift[$i]) {
                    $tabProblem = "第 $($i + 1) 步方向不对：shift=$([bool]$step.shift)"
                } elseif ([string]$step.activeId -ne 'y901-ime') {
                    $tabProblem = "第 $($i + 1) 步浏览器把焦点带到了 '$([string]$step.activeId)'，应仍为 y901-ime"
                } elseif ($focusedIds.Count -ne 1 -or $focusedIds[0] -ne $id) {
                    $tabProblem = "第 $($i + 1) 步 ARIA 镜像焦点应为唯一的 $id，实际 $($focusedIds -join ',')"
                } elseif ($label -ne $expectedLabels[$i]) {
                    $tabProblem = "第 $($i + 1) 步焦点代理名字应为 $($expectedLabels[$i])，实际 $label"
                } elseif ([string]$step.imeValue -ne $expectedValues[$i]) {
                    $tabProblem = ("第 $($i + 1) 步隐藏 IME value 应为 " +
                        "'$($expectedValues[$i])'，实际 '$([string]$step.imeValue)'")
                } elseif ($axName -ne $expectedLabels[$i] -or
                    $axValue -ne $expectedValues[$i]) {
                    $tabProblem = ("第 $($i + 1) 步 AX 焦点应为 " +
                        "$($expectedLabels[$i])/'$($expectedValues[$i])'，" +
                        "实际 $axName/'$axValue'")
                } elseif ([int]$step.secretLeakCount -ne 0) {
                    $tabProblem = "第 $($i + 1) 步敏感值泄漏计数为 $([int]$step.secretLeakCount)"
                } elseif ($i -in @(0, 2)) {
                    if ($description -notmatch '敏感内容已隐藏' -or
                        $axDescription -notmatch '敏感内容已隐藏') {
                        $tabProblem = "第 $($i + 1) 步敏感焦点描述没有遮蔽：$description / $axDescription"
                    }
                } elseif ($description -notmatch '8080' -or $axDescription -notmatch '8080') {
                    $tabProblem = "第 $($i + 1) 步端口焦点描述没有当前值：$description / $axDescription"
                }
                if ($tabProblem) { break }
            }
        }
        if ($tabProblem) {
            Write-Output "[web-smoke] FAIL: $tabProblem"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 10) 表格方向键导航：活动单元格 + 焦点代理 + AX 关系同步 ----
    Write-Output '==> a11y.html（表格方向键导航）'
    try {
        $a11yUrl = "http://127.0.0.1:$port/a11y.html"
        $probe = Invoke-CdpProbe -Name 'table' -Url $a11yUrl `
            -UrlFragment 'a11y.html' -Scale '1' -Mode 'table'
        $tabPath = @($probe.tabPath | ForEach-Object { [string]$_ })
        $steps = @($probe.steps)
        $expectedPath = @('pass-in', 'port-in', 'secret-note', 'cancel', 'save', 'history')
        $expected = @(
            @{ Key = 'initial'; Target = 'y901-a11y-history_u23_r0c0'; Cell = '2026-11-14 10:32'; Row = 'row 0' },
            @{ Key = 'ArrowRight'; Target = 'y901-a11y-history_u23_r0c1'; Cell = '成功'; Row = 'row 0' },
            @{ Key = 'ArrowDown'; Target = 'y901-a11y-history_u23_r1c1'; Cell = '失败'; Row = 'row 1' },
            @{ Key = 'Home'; Target = 'y901-a11y-history_u23_r0c1'; Cell = '成功'; Row = 'row 0' },
            @{ Key = 'End'; Target = 'y901-a11y-history_u23_r2c1'; Cell = '成功'; Row = 'row 2' }
        )
        Write-Output ("[web-smoke] Table Tab 路径 = " + ($tabPath -join ' -> '))
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] Table step key=$([string]$step.key) " +
                "active=$([string]$step.activeId) mirror=$(@($step.focusedIds) -join ',') " +
                "cell=$([string]$step.targetId)/$([string]$step.cellLabel) " +
                "value=$([string]$step.historyValue) " +
                "ime=$([string]$step.imeLabel)/'$([string]$step.imeDescription)' " +
                "AX=$([string]$step.axFocus.name)/'$([string]$step.axFocus.value)' " +
                "AXcell=$([string]$step.axTargetId)/$([string]$step.axTargetRole)")
        }

        $tableProblem = ''
        if (($tabPath -join ',') -ne ($expectedPath -join ',')) {
            $tableProblem = "Tab 到表格的路径不对：$($tabPath -join ',')"
        } elseif ($steps.Count -ne $expected.Count) {
            $tableProblem = "表格键盘步骤数应为 $($expected.Count)，实际 $($steps.Count)"
        } else {
            for ($i = 0; $i -lt $steps.Count; $i++) {
                $step = $steps[$i]
                $want = $expected[$i]
                $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
                if ([string]$step.key -ne [string]$want.Key) {
                    $tableProblem = "第 $($i + 1) 步按键应为 $($want.Key)，实际 $([string]$step.key)"
                } elseif ([string]$step.activeId -ne 'y901-ime') {
                    $tableProblem = "第 $($i + 1) 步浏览器焦点应为 y901-ime，实际 $([string]$step.activeId)"
                } elseif ($focusedIds.Count -ne 1 -or $focusedIds[0] -ne 'history') {
                    $tableProblem = "第 $($i + 1) 步 ARIA 镜像焦点应唯一为 history，实际 $($focusedIds -join ',')"
                } elseif ([string]$step.targetId -ne [string]$want.Target -or
                    [string]$step.cellLabel -ne [string]$want.Cell -or
                    [string]$step.role -ne 'cell') {
                    $tableProblem = ("第 $($i + 1) 步活动单元格不对：" +
                        "$([string]$step.targetId)/$([string]$step.cellLabel)/$([string]$step.role)")
                } elseif ([string]$step.historyValue -ne [string]$want.Row) {
                    $tableProblem = "第 $($i + 1) 步表格值应为 $($want.Row)，实际 $([string]$step.historyValue)"
                } elseif ([string]$step.imeLabel -ne '连接历史' -or
                    [string]$step.proxyId -ne 'history' -or
                    [string]$step.imeDescription -notmatch [regex]::Escape("当前单元格：$($want.Cell)")) {
                    $tableProblem = ("第 $($i + 1) 步焦点代理描述不对：" +
                        "$([string]$step.imeLabel)/$([string]$step.proxyId)/" +
                        "'$([string]$step.imeDescription)'")
                } elseif ([string]$step.axTargetId -ne [string]$want.Target -or
                    [string]$step.axTargetRole -ne 'cell') {
                    $tableProblem = ("第 $($i + 1) 步 Chrome AX 活动单元格不对：" +
                        "$([string]$step.axTargetId)/$([string]$step.axTargetRole)")
                } elseif ([string]$step.axFocus.role -ne 'textbox' -or
                    [string]$step.axFocus.name -ne '连接历史' -or
                    [string]$step.axFocus.value -ne '' -or
                    [string]$step.axFocus.description -notmatch [regex]::Escape("当前单元格：$($want.Cell)")) {
                    $tableProblem = ("第 $($i + 1) 步 AX 焦点代理不对：" +
                        "$([string]$step.axFocus.role)/$([string]$step.axFocus.name)/" +
                        "'$([string]$step.axFocus.value)'/'$([string]$step.axFocus.description)'")
                }
                if ($tableProblem) { break }
            }
        }
        if ($tableProblem) {
            Write-Output "[web-smoke] FAIL: $tableProblem"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 11) TreeView / ListView：活动项、项名、焦点代理与 AX 同步 ----
    Write-Output '==> collections.html（TreeView / ListView 键盘导航）'
    try {
        $collectionsUrl = "http://127.0.0.1:$port/collections.html"
        $probe = Invoke-CdpProbe -Name 'collections' -Url $collectionsUrl `
            -UrlFragment 'collections.html' -Scale '1' -Mode 'collections'
        $transitions = @($probe.transitions | ForEach-Object { [string]$_ })
        $treeAriaToggle = $probe.treeAriaToggle
        $treeSteps = @($probe.treeSteps)
        $listSteps = @($probe.listSteps)
        $ariaFocusExpand = @($treeAriaToggle.focusedIdsAfterExpand)
        $ariaFocusCollapse = @($treeAriaToggle.focusedIdsAfterCollapse)
        $expectedTransitions = @('Tab -> files', 'Tab -> tasks')
        $expectedTree = @(
            @{ Key = 'Tab'; Target = ''; Label = ''; Role = ''; Value = ''; Items = 4 },
            @{ Key = 'ArrowDown'; Target = 'y901-a11y-files_u23_i0'; Label = 'src'; Role = 'treeitem'; Value = '0'; Items = 4 },
            @{ Key = 'ArrowDown'; Target = 'y901-a11y-files_u23_i1'; Label = 'main.rs'; Role = 'treeitem'; Value = '0.0'; Items = 4 },
            @{ Key = 'ArrowUp'; Target = 'y901-a11y-files_u23_i0'; Label = 'src'; Role = 'treeitem'; Value = '0'; Items = 4 },
            @{ Key = 'ArrowRight'; Target = 'y901-a11y-files_u23_i1'; Label = 'main.rs'; Role = 'treeitem'; Value = '0.0'; Items = 4 },
            @{ Key = 'ArrowLeft'; Target = 'y901-a11y-files_u23_i0'; Label = 'src'; Role = 'treeitem'; Value = '0'; Items = 4 },
            @{ Key = 'ArrowLeft'; Target = 'y901-a11y-files_u23_i0'; Label = 'src'; Role = 'treeitem'; Value = '0'; Items = 2 },
            @{ Key = 'End'; Target = 'y901-a11y-files_u23_i1'; Label = 'README.md'; Role = 'treeitem'; Value = '1'; Items = 2 },
            @{ Key = 'Home'; Target = 'y901-a11y-files_u23_i0'; Label = 'src'; Role = 'treeitem'; Value = '0'; Items = 2 }
        )
        $expectedList = @(
            @{ Key = 'Tab'; Target = ''; Label = ''; Role = ''; Value = '' },
            @{ Key = 'ArrowDown'; Target = 'y901-a11y-tasks_u23_item0'; Label = '构建成功'; Role = 'listitem'; Value = '' },
            @{ Key = 'ArrowDown'; Target = 'y901-a11y-tasks_u23_item1'; Label = '运行测试'; Role = 'listitem'; Value = '' },
            @{ Key = 'End'; Target = 'y901-a11y-tasks_u23_item3'; Label = '清理缓存'; Role = 'listitem'; Value = '' },
            @{ Key = 'Home'; Target = 'y901-a11y-tasks_u23_item0'; Label = '构建成功'; Role = 'listitem'; Value = '' }
        )
        Write-Output ("[web-smoke] Collections 焦点迁移 = " + ($transitions -join ' -> '))
        Write-Output ("[web-smoke] Tree ARIA activate=$([string]$treeAriaToggle.id) " +
            "actions=$([string]$treeAriaToggle.actionsBefore)->$([string]$treeAriaToggle.actionsAfterExpand) " +
            "expanded=$([string]$treeAriaToggle.expandedBefore)->" +
            "$([string]$treeAriaToggle.expandedAfterExpand)->$([string]$treeAriaToggle.expandedAfterCollapse) " +
            "items=$([int]$treeAriaToggle.itemsAfterExpand)/$([int]$treeAriaToggle.itemsAfterCollapse) " +
            "active=$([string]$treeAriaToggle.activeIdAfterExpand)/$([string]$treeAriaToggle.activeIdAfterCollapse) " +
            "mirror=$(@($treeAriaToggle.focusedIdsAfterExpand) -join ',')")
        foreach ($step in $treeSteps) {
            Write-Output ("[web-smoke] Tree step key=$([string]$step.key) " +
                "active=$([string]$step.activeId) mirror=$(@($step.focusedIds) -join ',') " +
                "item=$([string]$step.targetId)/$([string]$step.label)/$([string]$step.role) " +
                "value=$([string]$step.value) items=$([int]$step.treeItemCount) " +
                "ime=$([string]$step.imeLabel)/'$([string]$step.imeDescription)' " +
                "AX=$([string]$step.axTargetId)/$([string]$step.axTargetRole)")
        }
        foreach ($step in $listSteps) {
            Write-Output ("[web-smoke] List step key=$([string]$step.key) " +
                "active=$([string]$step.activeId) mirror=$(@($step.focusedIds) -join ',') " +
                "item=$([string]$step.targetId)/$([string]$step.label)/$([string]$step.role) " +
                "value=$([string]$step.value) items=$([int]$step.listItemCount) " +
                "ime=$([string]$step.imeLabel)/'$([string]$step.imeDescription)' " +
                "AX=$([string]$step.axTargetId)/$([string]$step.axTargetRole)")
        }

        $collectionsProblem = ''
        if (($transitions -join ',') -ne ($expectedTransitions -join ',')) {
            $collectionsProblem = "焦点迁移应为 $($expectedTransitions -join ',')，实际 $($transitions -join ',')"
        } elseif ([string]$treeAriaToggle.id -ne 'files#i0' -or
            [string]$treeAriaToggle.domId -ne 'y901-a11y-files_u23_i0' -or
            [string]$treeAriaToggle.role -ne 'treeitem') {
            $collectionsProblem = ("Tree ARIA 目标不对：" +
                "$([string]$treeAriaToggle.id)/$([string]$treeAriaToggle.domId)/" +
                "$([string]$treeAriaToggle.role)")
        } elseif ([string]$treeAriaToggle.actionsBefore -notmatch '(^|\s)expand(\s|$)' -or
            [string]$treeAriaToggle.actionsAfterExpand -notmatch '(^|\s)collapse(\s|$)' -or
            [string]$treeAriaToggle.expandedBefore -ne 'false' -or
            [string]$treeAriaToggle.expandedAfterExpand -ne 'true' -or
            [string]$treeAriaToggle.expandedAfterCollapse -ne 'false') {
            $collectionsProblem = ("Tree ARIA 展开动作不对：" +
                "actions='$([string]$treeAriaToggle.actionsBefore)'/" +
                "'$([string]$treeAriaToggle.actionsAfterExpand)' " +
                "expanded=$([string]$treeAriaToggle.expandedBefore)/" +
                "$([string]$treeAriaToggle.expandedAfterExpand)/" +
                "$([string]$treeAriaToggle.expandedAfterCollapse)")
        } elseif ([int]$treeAriaToggle.itemsAfterExpand -ne 4 -or
            [int]$treeAriaToggle.itemsAfterCollapse -ne 2) {
            $collectionsProblem = ("Tree ARIA 可见项数不对：" +
                "$([int]$treeAriaToggle.itemsAfterExpand)/" +
                "$([int]$treeAriaToggle.itemsAfterCollapse)")
        } elseif ([string]$treeAriaToggle.activeIdBefore -ne 'y901-ime' -or
            [string]$treeAriaToggle.activeIdAfterExpand -ne 'y901-ime' -or
            [string]$treeAriaToggle.activeIdAfterCollapse -ne 'y901-ime') {
            $collectionsProblem = ("Tree ARIA 激活抢走了 IME 焦点：" +
                "$([string]$treeAriaToggle.activeIdBefore)/" +
                "$([string]$treeAriaToggle.activeIdAfterExpand)/" +
                "$([string]$treeAriaToggle.activeIdAfterCollapse)")
        } elseif ($ariaFocusExpand.Count -ne 1 -or
            [string]$ariaFocusExpand[0] -ne 'files' -or
            $ariaFocusCollapse.Count -ne 1 -or
            [string]$ariaFocusCollapse[0] -ne 'files') {
            $collectionsProblem = ("Tree ARIA 激活后镜像焦点不对：" +
                "$(@($treeAriaToggle.focusedIdsAfterExpand) -join ',')/" +
                "$(@($treeAriaToggle.focusedIdsAfterCollapse) -join ',')")
        } elseif ($treeSteps.Count -ne $expectedTree.Count) {
            $collectionsProblem = "TreeView 步骤数应为 $($expectedTree.Count)，实际 $($treeSteps.Count)"
        } elseif ($listSteps.Count -ne $expectedList.Count) {
            $collectionsProblem = "ListView 步骤数应为 $($expectedList.Count)，实际 $($listSteps.Count)"
        } else {
            for ($i = 0; $i -lt $treeSteps.Count; $i++) {
                $step = $treeSteps[$i]
                $want = $expectedTree[$i]
                $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
                if ([string]$step.key -ne [string]$want.Key) {
                    $collectionsProblem = "Tree 第 $($i + 1) 步按键应为 $($want.Key)，实际 $([string]$step.key)"
                } elseif ([string]$step.activeId -ne 'y901-ime' -or
                    $focusedIds.Count -ne 1 -or $focusedIds[0] -ne 'files') {
                    $collectionsProblem = ("Tree 第 $($i + 1) 步焦点不对：" +
                        "active=$([string]$step.activeId) mirror=$($focusedIds -join ',')")
                } elseif ([string]$step.targetId -ne [string]$want.Target -or
                    [string]$step.label -ne [string]$want.Label -or
                    [string]$step.role -ne [string]$want.Role) {
                    $collectionsProblem = ("Tree 第 $($i + 1) 步活动项不对：" +
                        "$([string]$step.targetId)/$([string]$step.label)/$([string]$step.role)")
                } elseif ([string]$step.value -ne [string]$want.Value -or
                    [int]$step.treeItemCount -ne [int]$want.Items) {
                    $collectionsProblem = ("Tree 第 $($i + 1) 步选中路径/可见项数不对：" +
                        "value='$([string]$step.value)' items=$([int]$step.treeItemCount)")
                } elseif ([string]$step.proxyId -ne 'files' -or
                    [string]$step.imeLabel -ne '项目文件' -or
                    ($want.Target -ne '' -and
                        [string]$step.imeDescription -notmatch [regex]::Escape("当前树节点：$($want.Label)"))) {
                    $collectionsProblem = ("Tree 第 $($i + 1) 步焦点代理不对：" +
                        "$([string]$step.proxyId)/$([string]$step.imeLabel)/" +
                        "'$([string]$step.imeDescription)'")
                } elseif ($want.Target -ne '' -and
                    ([string]$step.axTargetId -ne [string]$want.Target -or
                        [string]$step.axTargetRole -ne 'treeitem')) {
                    $collectionsProblem = ("Tree 第 $($i + 1) 步 Chrome AX 活动项不对：" +
                        "$([string]$step.axTargetId)/$([string]$step.axTargetRole)")
                } elseif ([string]$step.axFocus.role -ne 'textbox' -or
                    [string]$step.axFocus.name -ne '项目文件' -or
                    [string]$step.axFocus.value -ne '') {
                    $collectionsProblem = ("Tree 第 $($i + 1) 步 AX 焦点代理不对：" +
                        "$([string]$step.axFocus.role)/$([string]$step.axFocus.name)/" +
                        "'$([string]$step.axFocus.value)'")
                }
                if ($collectionsProblem) { break }
            }
            if (-not $collectionsProblem) {
                for ($i = 0; $i -lt $listSteps.Count; $i++) {
                    $step = $listSteps[$i]
                    $want = $expectedList[$i]
                    $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
                    if ([string]$step.key -ne [string]$want.Key) {
                        $collectionsProblem = "List 第 $($i + 1) 步按键应为 $($want.Key)，实际 $([string]$step.key)"
                    } elseif ([string]$step.activeId -ne 'y901-ime' -or
                        $focusedIds.Count -ne 1 -or $focusedIds[0] -ne 'tasks') {
                        $collectionsProblem = ("List 第 $($i + 1) 步焦点不对：" +
                            "active=$([string]$step.activeId) mirror=$($focusedIds -join ',')")
                    } elseif ([string]$step.targetId -ne [string]$want.Target -or
                        [string]$step.label -ne [string]$want.Label -or
                        [string]$step.role -ne [string]$want.Role -or
                        [string]$step.value -ne [string]$want.Value) {
                        $collectionsProblem = ("List 第 $($i + 1) 步活动项不对：" +
                            "$([string]$step.targetId)/$([string]$step.label)/" +
                            "$([string]$step.role)/'$([string]$step.value)'")
                    } elseif ([int]$step.listItemCount -ne 4 -or
                        [int]$step.treeItemCount -ne 2) {
                        $collectionsProblem = ("List 第 $($i + 1) 步可见项数不对：" +
                            "list=$([int]$step.listItemCount) tree=$([int]$step.treeItemCount)")
                    } elseif ([string]$step.proxyId -ne 'tasks' -or
                        [string]$step.imeLabel -ne '最近任务' -or
                        ($want.Target -ne '' -and
                            [string]$step.imeDescription -notmatch [regex]::Escape("当前列表项：$($want.Label)"))) {
                        $collectionsProblem = ("List 第 $($i + 1) 步焦点代理不对：" +
                            "$([string]$step.proxyId)/$([string]$step.imeLabel)/" +
                            "'$([string]$step.imeDescription)'")
                    } elseif ($want.Target -ne '' -and
                        ([string]$step.axTargetId -ne [string]$want.Target -or
                            [string]$step.axTargetRole -ne 'listitem')) {
                        $collectionsProblem = ("List 第 $($i + 1) 步 Chrome AX 活动项不对：" +
                            "$([string]$step.axTargetId)/$([string]$step.axTargetRole)")
                    } elseif ([string]$step.axFocus.role -ne 'textbox' -or
                        [string]$step.axFocus.name -ne '最近任务' -or
                        [string]$step.axFocus.value -ne '') {
                        $collectionsProblem = ("List 第 $($i + 1) 步 AX 焦点代理不对：" +
                            "$([string]$step.axFocus.role)/$([string]$step.axFocus.name)/" +
                            "'$([string]$step.axFocus.value)'")
                    }
                    if ($collectionsProblem) { break }
                }
            }
        }
        if ($collectionsProblem) {
            Write-Output "[web-smoke] FAIL: $collectionsProblem"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 12) Tabs：活动页签、ARIA tablist、焦点代理与 AX 同步 ----
    Write-Output '==> tabs.html（Tabs 键盘导航）'
    try {
        $tabsUrl = "http://127.0.0.1:$port/tabs.html"
        $probe = Invoke-CdpProbe -Name 'tabs' -Url $tabsUrl `
            -UrlFragment 'tabs.html' -Scale '1' -Mode 'tabs'
        $steps = @($probe.steps)
        $expected = @(
            @{ Key = 'Tab'; Target = 'y901-a11y-views_u23_tab0'; Label = '概览'; Role = 'tab' },
            @{ Key = 'ArrowRight'; Target = 'y901-a11y-views_u23_tab1'; Label = '活动'; Role = 'tab' },
            @{ Key = 'ArrowRight'; Target = 'y901-a11y-views_u23_tab2'; Label = '设置'; Role = 'tab' },
            @{ Key = 'End'; Target = 'y901-a11y-views_u23_tab2'; Label = '设置'; Role = 'tab' },
            @{ Key = 'Home'; Target = 'y901-a11y-views_u23_tab0'; Label = '概览'; Role = 'tab' },
            @{ Key = 'ArrowLeft'; Target = 'y901-a11y-views_u23_tab2'; Label = '设置'; Role = 'tab' },
            @{ Key = 'ArrowRight'; Target = 'y901-a11y-views_u23_tab0'; Label = '概览'; Role = 'tab' }
        )
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] Tabs step key=$([string]$step.key) " +
                "active=$([string]$step.activeId) mirror=$(@($step.focusedIds) -join ',') " +
                "tab=$([string]$step.targetId)/$([string]$step.label)/$([string]$step.role) " +
                "count=$([int]$step.tabCount) " +
                "ime=$([string]$step.imeLabel)/'$([string]$step.imeDescription)' " +
                "AX=$([string]$step.axTargetId)/$([string]$step.axTargetRole)")
        }

        $tabsProblem = ''
        if ($steps.Count -ne $expected.Count) {
            $tabsProblem = "Tabs 步骤数应为 $($expected.Count)，实际 $($steps.Count)"
        } else {
            for ($i = 0; $i -lt $steps.Count; $i++) {
                $step = $steps[$i]
                $want = $expected[$i]
                $focusedIds = @($step.focusedIds | ForEach-Object { [string]$_ })
                if ([string]$step.key -ne [string]$want.Key) {
                    $tabsProblem = "Tabs 第 $($i + 1) 步按键应为 $($want.Key)，实际 $([string]$step.key)"
                } elseif ([string]$step.activeId -ne 'y901-ime' -or
                    $focusedIds.Count -ne 1 -or $focusedIds[0] -ne 'views') {
                    $tabsProblem = ("Tabs 第 $($i + 1) 步焦点不对：" +
                        "active=$([string]$step.activeId) mirror=$($focusedIds -join ',')")
                } elseif ([string]$step.targetId -ne [string]$want.Target -or
                    [string]$step.label -ne [string]$want.Label -or
                    [string]$step.role -ne [string]$want.Role) {
                    $tabsProblem = ("Tabs 第 $($i + 1) 步活动页签不对：" +
                        "$([string]$step.targetId)/$([string]$step.label)/$([string]$step.role)")
                } elseif ([int]$step.tabCount -ne 3) {
                    $tabsProblem = "Tabs 第 $($i + 1) 步页签数应为 3，实际 $([int]$step.tabCount)"
                } elseif ([string]$step.proxyId -ne 'views' -or
                    [string]$step.imeLabel -ne '工作区视图' -or
                    [string]$step.imeDescription -notmatch
                        [regex]::Escape("标签栏；当前标签页：$($want.Label)")) {
                    $tabsProblem = ("Tabs 第 $($i + 1) 步焦点代理不对：" +
                        "$([string]$step.proxyId)/$([string]$step.imeLabel)/" +
                        "'$([string]$step.imeDescription)'")
                } elseif ([string]$step.axTargetId -ne [string]$want.Target -or
                    [string]$step.axTargetRole -ne 'tab') {
                    $tabsProblem = ("Tabs 第 $($i + 1) 步 Chrome AX 活动页签不对：" +
                        "$([string]$step.axTargetId)/$([string]$step.axTargetRole)")
                } elseif ([string]$step.axFocus.role -ne 'textbox' -or
                    [string]$step.axFocus.name -ne '工作区视图' -or
                    [string]$step.axFocus.value -ne '' -or
                    [string]$step.axFocus.description -notmatch
                        [regex]::Escape("当前标签页：$($want.Label)")) {
                    $tabsProblem = ("Tabs 第 $($i + 1) 步 AX 焦点代理不对：" +
                        "$([string]$step.axFocus.role)/$([string]$step.axFocus.name)/" +
                        "'$([string]$step.axFocus.value)'/$([string]$step.axFocus.description)")
                }
                if ($tabsProblem) { break }
            }
        }
        if ($tabsProblem) {
            Write-Output "[web-smoke] FAIL: $tabsProblem"
            $fail++
        } else {
            $treeAction = $probe.treeAction
            if (-not $treeAction) {
                Write-Output '[web-smoke] FAIL: 缺少 Tabs tree-action 验收结果'
                $fail++
            } elseif (-not [bool]$treeAction.before.hasIndex -or
                [string]$treeAction.before.selected -ne '0' -or
                [bool]$treeAction.missing.ok -or
                [string]$treeAction.missing.error -eq '' -or
                [bool]$treeAction.invalid.ok -or
                [string]$treeAction.invalid.error -eq '' -or
                [string]$treeAction.afterMissing.selected -ne '0' -or
                [string]$treeAction.afterInvalid.selected -ne '0') {
                Write-Output ("[web-smoke] FAIL: Tabs action 参数契约不对：" +
                    "$($treeAction | ConvertTo-Json -Depth 6 -Compress)")
                $fail++
            } elseif (-not [bool]$treeAction.valid.ok -or
                -not [bool]$treeAction.valid.handled -or
                [string]$treeAction.valid.result -ne 'redraw' -or
                [string]$treeAction.afterValid.selected -ne '1' -or
                [string]$treeAction.afterValid.value -ne '1' -or
                [string]$treeAction.targetId -ne 'y901-a11y-views_u23_tab1' -or
                [string]$treeAction.label -ne '活动' -or
                [string]$treeAction.imeDescription -notmatch
                    [regex]::Escape('当前标签页：活动') -or
                [string]$treeAction.axTargetId -ne 'y901-a11y-views_u23_tab1') {
                Write-Output ("[web-smoke] FAIL: Tabs 合法 select(index=1) 未生效：" +
                    "$($treeAction | ConvertTo-Json -Depth 6 -Compress)")
                $fail++
            } else {
                Write-Output ("[web-smoke] Tabs tree-action=missing/invalid rejected " +
                    "select=index:1/$($treeAction.valid.result) " +
                    "target=$($treeAction.targetId) label=$($treeAction.label)")
            }
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 13b) Dock 分隔条：独立 separator、方向/值、焦点与方向键 ----
    Write-Output '==> a11y-dock.html（Dock 分隔条无障碍）'
    try {
        $dockUrl = "http://127.0.0.1:$port/a11y-dock.html"
        $probe = Invoke-CdpProbe -Name 'a11y-dock' -Url $dockUrl `
            -UrlFragment 'a11y-dock.html' -Scale '1' -Mode 'a11y-dock' -TimeoutMs 30000
        $steps = @($probe.steps)
        foreach ($step in $steps) {
            $axNames = @($step.axDockActive.relatedNodes |
                ForEach-Object { [string]$_.name }) -join ','
            Write-Output ("[web-smoke] Dock step key=$([string]$step.key) " +
                "dock=$([bool]$step.dockFocused)/$([string]$step.dockActive.targetId) " +
                "proxy='$([string]$step.proxy.description)' " +
                "AX=$axNames")
        }
        $dockProblem = Test-A11yDockProbe -Probe $probe
        if ($dockProblem) {
            Write-Output "[web-smoke] FAIL: $dockProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] Dock separators=3 orientation=vertical/vertical/horizontal " +
                "left=200->216 bottom=120->136 AX=separator")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 13c) SplitView：separator、默认激活聚焦与 2% 步进 ----
    Write-Output '==> a11y-split.html（SplitView 分隔条无障碍）'
    try {
        $splitUrl = "http://127.0.0.1:$port/a11y-split.html"
        $probe = Invoke-CdpProbe -Name 'a11y-split' -Url $splitUrl `
            -UrlFragment 'a11y-split.html' -Scale '1' -Mode 'a11y-split' -TimeoutMs 30000
        $steps = @($probe.steps)
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] SplitView step key=$([string]$step.key) " +
                "value=$([string]$step.separator.valueNow) " +
                "focus=$(@($step.focusedIds) -join ',') " +
                "proxy='$([string]$step.proxy.description)'")
        }
        $splitProblem = Test-A11ySplitProbe -Probe $probe
        if ($splitProblem) {
            Write-Output "[web-smoke] FAIL: $splitProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] SplitView separator=1 orientation=vertical " +
                "value=0.28->0.30 focus=split-demo AX=separator")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 13d) Slider：水平方向、默认激活聚焦与 5% 步进 ----
    Write-Output '==> a11y-slider.html（Slider 滑杆无障碍）'
    try {
        $sliderUrl = "http://127.0.0.1:$port/a11y-slider.html"
        $probe = Invoke-CdpProbe -Name 'a11y-slider' -Url $sliderUrl `
            -UrlFragment 'a11y-slider.html' -Scale '1' -Mode 'a11y-slider' -TimeoutMs 30000
        $steps = @($probe.steps)
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] Slider step key=$([string]$step.key) " +
                "value=$([string]$step.slider.valueNow) " +
                "focus=$(@($step.focusedIds) -join ',') " +
                "proxy='$([string]$step.proxy.description)'")
        }
        $sliderProblem = Test-A11ySliderProbe -Probe $probe
        if ($sliderProblem) {
            Write-Output "[web-smoke] FAIL: $sliderProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] Slider role=slider orientation=horizontal " +
                "value=0.40->0.45 focus=slider-demo AX=slider")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 13e) Checkbox / Switch / RadioGroup：状态、焦点与虚拟选项 select ----
    Write-Output '==> a11y-toggles.html（复选框/开关/单选组无障碍）'
    try {
        $togglesUrl = "http://127.0.0.1:$port/a11y-toggles.html"
        $probe = Invoke-CdpProbe -Name 'a11y-toggles' -Url $togglesUrl `
            -UrlFragment 'a11y-toggles.html' -Scale '1' -Mode 'a11y-toggles' -TimeoutMs 30000
        $steps = @($probe.steps)
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] Toggles step key=$([string]$step.key) " +
                "checkbox=$([string]$step.checkbox.checked) " +
                "switch=$([string]$step.switch.checked) " +
                "radio=$([string]$step.radioGroupActive.label) " +
                "focus=$(@($step.focusedIds) -join ',') " +
                "proxy='$([string]$step.proxy.description)'")
        }
        $togglesProblem = Test-A11yTogglesProbe -Probe $probe
        if ($togglesProblem) {
            Write-Output "[web-smoke] FAIL: $togglesProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] Toggles checkbox=false->true switch=false->true " +
                "radio=稳定版->每日构建 focus=控件本身 AX=checkbox/switch/radio")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 13f) 复合控件虚拟子项：默认激活后父控件持焦 ----
    Write-Output '==> a11y-composite-focus.html（Tabs/Tree/List/Table/Accordion 激活归焦）'
    try {
        $compositeFocusUrl = "http://127.0.0.1:$port/a11y-composite-focus.html"
        $probe = Invoke-CdpProbe -Name 'a11y-composite-focus' `
            -Url $compositeFocusUrl -UrlFragment 'a11y-composite-focus.html' `
            -Scale '1' -Mode 'a11y-composite-focus' -TimeoutMs 30000
        $steps = @($probe.steps)
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] CompositeFocus step key=$([string]$step.key) " +
                "focus=$(@($step.focusedIds) -join ',') " +
                "table=$([string]$step.table.activeTargetLabel)/" +
                "headerSort=$([string]$step.tableHeader.sort) " +
                "accordion=$([string]$step.accordion.activeTargetLabel)/" +
                "expanded=$([string]$step.accordionHeader1.expanded) " +
                "proxy='$([string]$step.proxy.description)'")
        }
        $compositeFocusProblem = Test-A11yCompositeFocusProbe -Probe $probe
        if ($compositeFocusProblem) {
            Write-Output "[web-smoke] FAIL: $compositeFocusProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] CompositeFocus tab/tree/list/table/accordion " +
                "default activation keeps parent focus; table header sorted; " +
                "disabled accordion is a no-op")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 13g) DatePicker：combobox → grid、日期导航与禁用 no-op ----
    Write-Output '==> a11y-date-picker.html（日期选择器展开/导航/选择/禁用）'
    try {
        $datePickerUrl = "http://127.0.0.1:$port/a11y-date-picker.html"
        $probe = Invoke-CdpProbe -Name 'a11y-date-picker' -Url $datePickerUrl `
            -UrlFragment 'a11y-date-picker.html' -Scale '1' `
            -Mode 'a11y-date-picker' -TimeoutMs 30000
        $steps = @($probe.steps)
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] DatePicker step key=$([string]$step.key) " +
                "month='$([string]$step.calendar.label)' " +
                "active=$([string]$step.calendarActive.label)/" +
                "$([string]$step.calendarActive.dataId) " +
                "value=$([string]$step.due.value) " +
                "expanded=$([string]$step.due.expanded) " +
                "focus=$(@($step.focusedIds) -join ',') " +
                "proxy='$([string]$step.proxy.description)'")
        }
        $datePickerProblem = Test-A11yDatePickerProbe -Probe $probe
        if ($datePickerProblem) {
            Write-Output "[web-smoke] FAIL: $datePickerProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] DatePicker combobox->grid " +
                "2026-12-13->2026-12-14->2027-01-14->2026-12-14 " +
                "select=2026-12-20 focus=due/calendar AX=grid/gridcell")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 13) ComboBox / MenuBar：弹层焦点、ARIA 活动项与命令回写 ----
    Write-Output '==> composites.html（ComboBox / MenuBar 键盘导航）'
    try {
        $compositesUrl = "http://127.0.0.1:$port/composites.html"
        $probe = Invoke-CdpProbe -Name 'composites' -Url $compositesUrl `
            -UrlFragment 'composites.html' -Scale '1' -Mode 'composites' -TimeoutMs 25000
        $steps = @($probe.steps)
        $expectedKeys = @(
            'Tab -> combo',
            'Enter -> combo list',
            'ArrowDown -> 中',
            'ArrowDown -> 高',
            'Enter -> 高',
            'ARIA click -> combo open',
            'ARIA click -> combo closed',
            'Tab -> menubar',
            'ArrowRight -> 编辑',
            'Enter -> menu',
            'ArrowDown -> 重做',
            'Enter -> 重做'
        )
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] Composites step key=$([string]$step.key) " +
                "focus=$(@($step.focusedIds) -join ',') " +
                "combo=$([string]$step.priorityRole)/$([string]$step.priorityValue)/" +
                "expanded=$([string]$step.priorityExpanded)/" +
                "popup=$([string]$step.priorityHasPopup)/$([string]$step.priorityControls) " +
                "list=$([string]$step.listRole)/$([string]$step.listTargetLabel) " +
                "menubar=$([string]$step.menuBarTargetLabel)/" +
                "$([string]$step.menuBarTargetHasPopup)/$([string]$step.menuBarTargetControls) " +
                "menu=$([string]$step.menuPopupLabel)/$([string]$step.menuTargetLabel) " +
                "status='$([string]$step.menuStatus)' " +
                "ime=$([string]$step.imeLabel)/'$([string]$step.imeDescription)' " +
                "AX=$([string]$step.axPriorityTarget),$([string]$step.axMenuBarTarget)," +
                "$([string]$step.axMenuTarget)")
        }

        $compositesProblem = ''
        if ($steps.Count -ne $expectedKeys.Count) {
            $compositesProblem = "Composites 步骤数应为 $($expectedKeys.Count)，实际 $($steps.Count)"
        } else {
            for ($i = 0; $i -lt $expectedKeys.Count; $i++) {
                if ([string]$steps[$i].key -ne $expectedKeys[$i]) {
                    $compositesProblem = "Composites 第 $($i + 1) 步按键应为 $($expectedKeys[$i])，实际 $([string]$steps[$i].key)"
                    break
                }
            }
        }

        if (-not $compositesProblem) {
            $s0 = $steps[0]
            $f0 = @($s0.focusedIds | ForEach-Object { [string]$_ })
            if ([string]$s0.activeId -ne 'y901-ime' -or
                $f0.Count -ne 1 -or $f0[0] -ne 'priority' -or
                [string]$s0.priorityRole -ne 'combobox' -or
                [string]$s0.priorityLabel -ne '优先级' -or
                [string]$s0.priorityValue -ne '请选择' -or
                [string]$s0.priorityExpanded -ne 'false' -or
                [string]$s0.priorityHasPopup -ne 'listbox' -or
                [string]$s0.priorityControls -ne '' -or
                [string]$s0.imeLabel -ne '优先级' -or
                [string]$s0.imeDescription -notmatch [regex]::Escape('组合框；已折叠；当前值：请选择')) {
                $compositesProblem = "ComboBox Tab 聚焦/名称/值/展开态不对"
            }
        }
        if (-not $compositesProblem) {
            $s1 = $steps[1]
            $f1 = @($s1.focusedIds | ForEach-Object { [string]$_ })
            if ($f1.Count -ne 1 -or $f1[0] -ne 'priority-list' -or
                [string]$s1.listRole -ne 'listbox' -or
                [string]$s1.listLabel -ne '优先级' -or
                [string]$s1.listTargetId -ne 'y901-a11y-priority-list_u23_opt0' -or
                [string]$s1.listTargetRole -ne 'option' -or
                [string]$s1.listTargetLabel -ne '低' -or
                [int]$s1.listboxCount -ne 1 -or
                [int]$s1.optionCount -ne 3 -or
                [string]$s1.priorityExpanded -ne 'true' -or
                [string]$s1.priorityHasPopup -ne 'listbox' -or
                [string]$s1.priorityControls -ne [string]$s1.listDomId -or
                [string]$s1.imeDescription -notmatch [regex]::Escape('当前选项：低') -or
                [string]$s1.axPriorityTarget -ne 'y901-a11y-priority-list_u23_opt0') {
                $compositesProblem = "Enter 打开 ComboBox 列表后的 listbox/option/活动项不对"
            }
        }
        if (-not $compositesProblem) {
            foreach ($pair in @(@{ I = 2; Idx = 1; Label = '中' }, @{ I = 3; Idx = 2; Label = '高' })) {
                $step = $steps[$pair.I]
                $wantId = "y901-a11y-priority-list_u23_opt$($pair.Idx)"
                if ([string]$step.listTargetId -ne $wantId -or
                    [string]$step.listTargetLabel -ne $pair.Label -or
                    [string]$step.listTargetRole -ne 'option' -or
                    [string]$step.imeDescription -notmatch
                        [regex]::Escape("当前选项：$($pair.Label)") -or
                    [string]$step.axPriorityTarget -ne $wantId) {
                    $compositesProblem = "ComboBox ↓ 高亮未正确移动到 $($pair.Label)"
                    break
                }
            }
        }
        if (-not $compositesProblem) {
            $s4 = $steps[4]
            $f4 = @($s4.focusedIds | ForEach-Object { [string]$_ })
            if ($f4.Count -ne 1 -or $f4[0] -ne 'priority' -or
                [string]$s4.priorityValue -ne '高' -or
                [string]$s4.priorityExpanded -ne 'false' -or
                [string]$s4.priorityStatus -ne '优先级：高' -or
                [string]$s4.priorityHasPopup -ne 'listbox' -or
                [string]$s4.priorityControls -ne '' -or
                [int]$s4.listboxCount -ne 0 -or
                [int]$s4.optionCount -ne 0 -or
                [string]$s4.imeDescription -notmatch [regex]::Escape('已折叠；当前值：高')) {
                $compositesProblem = "ComboBox Enter 提交后值/状态/焦点恢复不对"
            }
        }
        if (-not $compositesProblem) {
            $s5 = $steps[5]
            $f5 = @($s5.focusedIds | ForEach-Object { [string]$_ })
            if ($f5.Count -ne 1 -or $f5[0] -ne 'priority-list' -or
                [string]$s5.priorityExpanded -ne 'true' -or
                [string]$s5.priorityHasPopup -ne 'listbox' -or
                [string]$s5.priorityControls -ne [string]$s5.listDomId -or
                [string]$s5.listRole -ne 'listbox' -or
                [string]$s5.listTargetId -ne 'y901-a11y-priority-list_u23_opt2' -or
                [string]$s5.listTargetLabel -ne '高' -or
                [int]$s5.listboxCount -ne 1 -or
                [int]$s5.optionCount -ne 3) {
                $compositesProblem = "ARIA combobox 默认激活未打开控件自身的列表"
            }
        }
        if (-not $compositesProblem) {
            $s6 = $steps[6]
            $f6 = @($s6.focusedIds | ForEach-Object { [string]$_ })
            if ($f6.Count -ne 1 -or $f6[0] -ne 'priority' -or
                [string]$s6.priorityExpanded -ne 'false' -or
                [string]$s6.priorityValue -ne '高' -or
                [string]$s6.priorityHasPopup -ne 'listbox' -or
                [string]$s6.priorityControls -ne '' -or
                [int]$s6.listboxCount -ne 0 -or
                [string]$s6.imeDescription -notmatch [regex]::Escape('已折叠；当前值：高')) {
                $compositesProblem = "ARIA combobox 展开态默认激活未收起列表"
            }
        }
        if (-not $compositesProblem) {
            $s7 = $steps[7]
            $f7 = @($s7.focusedIds | ForEach-Object { [string]$_ })
            if ($f7.Count -ne 1 -or $f7[0] -ne 'app-menu' -or
                [string]$s7.menuBarRole -ne 'menubar' -or
                [string]$s7.menuBarLabel -ne '应用菜单' -or
                [string]$s7.menuBarTargetId -ne 'y901-a11y-app-menu_u23_item0' -or
                [string]$s7.menuBarTargetRole -ne 'menuitem' -or
                [string]$s7.menuBarTargetLabel -ne '文件' -or
                [string]$s7.menuBarTargetHasPopup -ne 'menu' -or
                [string]$s7.menuBarTargetControls -ne '' -or
                [string]$s7.imeDescription -notmatch [regex]::Escape('当前菜单项：文件') -or
                [string]$s7.axMenuBarTarget -ne 'y901-a11y-app-menu_u23_item0') {
                $compositesProblem = "Tab 聚焦 MenuBar 后的 menubar/menuitem 活动项不对"
            }
        }
        if (-not $compositesProblem) {
            $s8 = $steps[8]
            if ([string]$s8.menuBarTargetId -ne 'y901-a11y-app-menu_u23_item1' -or
                [string]$s8.menuBarTargetLabel -ne '编辑' -or
                [string]$s8.menuBarTargetRole -ne 'menuitem' -or
                [string]$s8.menuBarTargetHasPopup -ne 'menu' -or
                [string]$s8.menuBarTargetControls -ne '' -or
                [string]$s8.imeDescription -notmatch [regex]::Escape('当前菜单项：编辑')) {
                $compositesProblem = "MenuBar → 未移动到「编辑」"
            }
        }
        if (-not $compositesProblem) {
            $s9 = $steps[9]
            $f9 = @($s9.focusedIds | ForEach-Object { [string]$_ })
            if ($f9.Count -ne 1 -or $f9[0] -ne 'app-menu.menu1' -or
                [string]$s9.menuPopupRole -ne 'menu' -or
                [string]$s9.menuPopupLabel -ne '编辑' -or
                [string]$s9.menuTargetId -ne 'y901-a11y-app-menu_u2e_menu1_u23_item0' -or
                [string]$s9.menuTargetRole -ne 'menuitem' -or
                [string]$s9.menuTargetLabel -ne '撤销' -or
                [string]$s9.menuBarTargetHasPopup -ne 'menu' -or
                [string]$s9.menuBarTargetControls -ne [string]$s9.menuPopupDomId -or
                [string]$s9.imeLabel -ne '编辑' -or
                [string]$s9.imeDescription -notmatch [regex]::Escape('当前菜单项：撤销') -or
                [string]$s9.axMenuTarget -ne 'y901-a11y-app-menu_u2e_menu1_u23_item0') {
                $compositesProblem = "Enter 打开 Menu 后的 menu/menuitem 活动项不对"
            }
        }
        if (-not $compositesProblem) {
            $s10 = $steps[10]
            if ([string]$s10.menuTargetId -ne 'y901-a11y-app-menu_u2e_menu1_u23_item1' -or
                [string]$s10.menuTargetLabel -ne '重做' -or
                [string]$s10.menuBarTargetHasPopup -ne 'menu' -or
                [string]$s10.menuBarTargetControls -ne [string]$s10.menuPopupDomId -or
                [string]$s10.imeDescription -notmatch [regex]::Escape('当前菜单项：重做') -or
                [string]$s10.axMenuTarget -ne 'y901-a11y-app-menu_u2e_menu1_u23_item1') {
                $compositesProblem = "Menu ↓ 未移动到「重做」"
            }
        }
        if (-not $compositesProblem) {
            $s11 = $steps[11]
            $f11 = @($s11.focusedIds | ForEach-Object { [string]$_ })
            if ($f11.Count -ne 1 -or $f11[0] -ne 'app-menu' -or
                [int]$s11.menuCount -ne 0 -or
                [string]$s11.menuBarTargetLabel -ne '编辑' -or
                [string]$s11.menuStatus -ne '菜单：编辑 / 重做' -or
                [string]$s11.priorityValue -ne '高' -or
                [string]$s11.menuBarTargetHasPopup -ne 'menu' -or
                [string]$s11.menuBarTargetControls -ne '' -or
                [string]$s11.imeDescription -notmatch [regex]::Escape('当前菜单项：编辑')) {
                $compositesProblem = "Menu Enter 提交后状态/关闭/焦点恢复不对"
            }
        }
        foreach ($step in $steps) {
            if ([string]$step.axFocus.role -ne 'textbox') {
                $compositesProblem = "Composites 某步 Chrome AX 焦点代理不是 textbox"
                break
            }
        }
        if ($compositesProblem) {
            Write-Output "[web-smoke] FAIL: $compositesProblem"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 15) ContextMenu / Dialog：右键、Esc、焦点陷阱与按钮提交 ----
    Write-Output '==> overlays.html（ContextMenu / Dialog 键盘与焦点）'
    try {
        $overlaysUrl = "http://127.0.0.1:$port/overlays.html"
        $probe = Invoke-CdpProbe -Name 'overlays' -Url $overlaysUrl `
            -UrlFragment 'overlays.html' -Scale '1' -Mode 'overlays' -TimeoutMs 25000
        $steps = @($probe.steps)
        $expectedKeys = @(
            'RightClick -> menu',
            'ArrowDown -> 粘贴',
            'Enter -> 粘贴',
            'RightClick -> reopen',
            'Escape -> menu closed',
            'Click -> dialog',
            'ArrowLeft -> 取消',
            'Tab -> still dialog',
            'Outside -> still dialog',
            'Escape -> dialog closed',
            'Click -> dialog again',
            'Enter -> 确定'
        )
        foreach ($step in $steps) {
            Write-Output ("[web-smoke] Overlays step key=$([string]$step.key) " +
                "focus=$(@($step.focusedIds) -join ',') " +
                "contextHasPopup=$([string]$step.contextHasPopup) " +
                "contextControls=$([string]$step.contextControls) " +
                "menu=$([string]$step.menuRole)/$([string]$step.menuTargetLabel) " +
                "dialog=$([string]$step.dialogRole)/$([string]$step.dialogModal)/" +
                "$([string]$step.dialogTargetLabel) " +
                "status='$([string]$step.status)' " +
                "ime=$([string]$step.imeLabel)/'$([string]$step.imeDescription)' " +
                "AX=$([string]$step.axMenuTargetRole),$([string]$step.axDialogTargetRole)")
        }

        $overlaysProblem = ''
        if ($steps.Count -ne $expectedKeys.Count) {
            $overlaysProblem = "Overlays 步骤数应为 $($expectedKeys.Count)，实际 $($steps.Count)"
        } else {
            for ($i = 0; $i -lt $expectedKeys.Count; $i++) {
                if ([string]$steps[$i].key -ne $expectedKeys[$i]) {
                    $overlaysProblem = "Overlays 第 $($i + 1) 步按键应为 $($expectedKeys[$i])，实际 $([string]$steps[$i].key)"
                    break
                }
            }
        }

        if (-not $overlaysProblem) {
            $s0 = $steps[0]
            $f0 = @($s0.focusedIds | ForEach-Object { [string]$_ })
            if ([string]$s0.activeId -ne 'y901-ime' -or
                $f0.Count -ne 1 -or $f0[0] -ne 'overlay-context__menu' -or
                [string]$s0.contextHasPopup -ne 'menu' -or
                [string]$s0.contextControls -eq '' -or
                [string]$s0.contextControls -ne [string]$s0.menuDomId -or
                [string]$s0.menuRole -ne 'menu' -or
                [string]$s0.menuLabel -ne '编辑操作' -or
                [string]$s0.menuTargetRole -ne 'menuitem' -or
                [string]$s0.menuTargetLabel -ne '复制' -or
                [int]$s0.menuitemCount -ne 3 -or
                [string]$s0.imeDescription -notmatch [regex]::Escape('当前菜单项：复制') -or
                [string]$s0.axMenuTargetRole -ne 'menuitem' -or
                [string]$s0.axMenuTargetName -ne '复制') {
                $overlaysProblem = "右键打开 ContextMenu 后的 menu/menuitem/焦点不对"
            }
        }
        if (-not $overlaysProblem) {
            $s1 = $steps[1]
            if ([string]$s1.menuTargetLabel -ne '粘贴' -or
                [string]$s1.imeDescription -notmatch [regex]::Escape('当前菜单项：粘贴') -or
                [string]$s1.axMenuTargetName -ne '粘贴') {
                $overlaysProblem = "ContextMenu ↓ 未移动到「粘贴」"
            }
        }
        if (-not $overlaysProblem) {
            $s2 = $steps[2]
            $f2 = @($s2.focusedIds | ForEach-Object { [string]$_ })
            if ([string]$s2.contextHasPopup -ne 'menu' -or
                [string]$s2.contextControls -ne '' -or
                [string]$s2.menuRole -ne '' -or
                [string]$s2.status -ne '右键：粘贴' -or
                $f2.Count -ne 0 -or
                [int]$s2.dialogCount -ne 0) {
                $overlaysProblem = "ContextMenu Enter 提交后状态/关闭/焦点清理不对"
            }
        }
        if (-not $overlaysProblem) {
            $s3 = $steps[3]
            $f3 = @($s3.focusedIds | ForEach-Object { [string]$_ })
            if ($f3.Count -ne 1 -or $f3[0] -ne 'overlay-context__menu' -or
                [string]$s3.menuDomId -eq '' -or
                [string]$s3.contextControls -ne [string]$s3.menuDomId -or
                [string]$s3.menuTargetLabel -ne '复制') {
                $overlaysProblem = "再次右键没有重新聚焦菜单第一项"
            }
        }
        if (-not $overlaysProblem) {
            $s4 = $steps[4]
            $f4 = @($s4.focusedIds | ForEach-Object { [string]$_ })
            if ([string]$s4.contextHasPopup -ne 'menu' -or
                [string]$s4.contextControls -ne '' -or
                [string]$s4.menuRole -ne '' -or
                [string]$s4.status -ne '右键：粘贴' -or
                $f4.Count -ne 0) {
                $overlaysProblem = "Escape 关闭 ContextMenu 后状态或焦点不对"
            }
        }
        if (-not $overlaysProblem) {
            $s5 = $steps[5]
            $f5 = @($s5.focusedIds | ForEach-Object { [string]$_ })
            if ($f5.Count -ne 1 -or $f5[0] -ne 'confirm-dialog' -or
                [string]$s5.dialogRole -ne 'dialog' -or
                [string]$s5.dialogLabel -ne '确认操作' -or
                [string]$s5.dialogModal -ne 'true' -or
                [string]$s5.dialogTargetRole -ne 'button' -or
                [string]$s5.dialogTargetLabel -ne '确定' -or
                [int]$s5.dialogCount -ne 1 -or
                [int]$s5.buttonCount -lt 3 -or
                [string]$s5.status -ne '状态：等待操作' -or
                [string]$s5.imeDescription -notmatch [regex]::Escape('对话框；当前按钮：确定') -or
                -not [bool]$s5.axDialogModal -or
                [string]$s5.axDialogTargetRole -ne 'button' -or
                [string]$s5.axDialogTargetName -ne '确定') {
                $overlaysProblem = "Dialog 打开后的 modal/焦点/虚拟按钮/代理播报不对"
            }
        }
        if (-not $overlaysProblem) {
            $s6 = $steps[6]
            if ([string]$s6.dialogTargetLabel -ne '取消' -or
                [string]$s6.imeDescription -notmatch [regex]::Escape('对话框；当前按钮：取消') -or
                [string]$s6.axDialogTargetName -ne '取消') {
                $overlaysProblem = "Dialog ← 未切换到「取消」"
            }
        }
        if (-not $overlaysProblem) {
            $s7 = $steps[7]
            $f7 = @($s7.focusedIds | ForEach-Object { [string]$_ })
            if ($f7.Count -ne 1 -or $f7[0] -ne 'confirm-dialog' -or
                [int]$s7.dialogCount -ne 1 -or
                [string]$s7.dialogTargetLabel -ne '取消') {
                $overlaysProblem = "Tab 逃出了 Dialog 焦点陷阱"
            }
        }
        if (-not $overlaysProblem) {
            $s8 = $steps[8]
            $f8 = @($s8.focusedIds | ForEach-Object { [string]$_ })
            if ($f8.Count -ne 1 -or $f8[0] -ne 'confirm-dialog' -or
                [int]$s8.dialogCount -ne 1 -or
                [string]$s8.imeDescription -notmatch [regex]::Escape('当前按钮：取消')) {
                $overlaysProblem = "点击 Dialog 外部后模态框被误关闭"
            }
        }
        if (-not $overlaysProblem) {
            $s9 = $steps[9]
            $f9 = @($s9.focusedIds | ForEach-Object { [string]$_ })
            if ([int]$s9.dialogCount -ne 0 -or
                $f9.Count -ne 1 -or $f9[0] -ne 'open-dialog' -or
                [string]$s9.status -ne '状态：等待操作') {
                $overlaysProblem = "Escape 关闭 Dialog 后状态或焦点恢复不对"
            }
        }
        if (-not $overlaysProblem) {
            $s10 = $steps[10]
            if ([string]$s10.dialogRole -ne 'dialog' -or
                [string]$s10.dialogTargetLabel -ne '确定') {
                $overlaysProblem = "再次打开 Dialog 后默认按钮没有重置为「确定」"
            }
        }
        if (-not $overlaysProblem) {
            $s11 = $steps[11]
            $f11 = @($s11.focusedIds | ForEach-Object { [string]$_ })
            if ([int]$s11.dialogCount -ne 0 -or
                $f11.Count -ne 1 -or $f11[0] -ne 'open-dialog' -or
                [string]$s11.status -ne '对话框：确定') {
                $overlaysProblem = "Dialog Enter 提交后命令/关闭/焦点恢复不对"
            }
        }
        if (-not $overlaysProblem) {
            $treeAction = $probe.treeAction
            if (-not $treeAction) {
                $overlaysProblem = '缺少浮层 tree-action 验收结果'
            } elseif (-not [bool]$treeAction.open.ok -or
                @($treeAction.open.commands) -notcontains 'overlays.open-dialog' -or
                [int]$treeAction.openedCommandCount -ne ([int]$treeAction.beforeOpen + 1) -or
                [string]$treeAction.openedLastCommand -ne 'overlays.open-dialog' -or
                -not [bool]$treeAction.openedPopup) {
                $overlaysProblem = "浮层 action 打开对话框失败：$($treeAction | ConvertTo-Json -Compress)"
            } elseif ([bool]$treeAction.invalid.ok -or
                [string]$treeAction.invalid.error -eq '' -or
                [int]$treeAction.invalidCommandCount -ne [int]$treeAction.beforeInvalid -or
                -not [bool]$treeAction.invalidStillOpen) {
                $overlaysProblem = "浮层 action 非法参数没有被拒绝：$($treeAction | ConvertTo-Json -Compress)"
            } elseif (-not [bool]$treeAction.select.ok -or
                @($treeAction.select.commands) -notcontains 'overlays.dialog.ok' -or
                [int]$treeAction.closedCommandCount -ne ([int]$treeAction.beforeInvalid + 1) -or
                [string]$treeAction.closedLastCommand -ne 'overlays.dialog.ok' -or
                [bool]$treeAction.closedPopup -or
                [string]$treeAction.status -ne '对话框：确定') {
                $overlaysProblem = "浮层 action 确认按钮失败：$($treeAction | ConvertTo-Json -Compress)"
            }
        }
        foreach ($step in $steps) {
            if ([string]$step.axFocusRole -ne 'textbox') {
                $overlaysProblem = "Overlays 某步 Chrome AX 焦点代理不是 textbox"
                break
            }
        }
        if ($overlaysProblem) {
            Write-Output "[web-smoke] FAIL: $overlaysProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] Overlays tree-action=open-dialog:click/" +
                "overlays.open-dialog invalid=rejected select=index:1/" +
                "overlays.dialog.ok status='$($probe.treeAction.status)'")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 16) 浏览器 Fullscreen API：无手势必须明确拒绝，真实点击进入/退出 ----
    Write-Output '==> fullscreen.html（真实 Fullscreen API）'
    try {
        $fullscreenUrl = "http://127.0.0.1:$port/fullscreen.html"
        $probe = Invoke-CdpProbe -Name 'fullscreen' -Url $fullscreenUrl `
            -UrlFragment 'fullscreen.html' -Scale '1' -Mode 'fullscreen'
        $supported = [bool]$probe.supported
        $idleError = [string]$probe.idleError
        $entered = [bool]$probe.entered
        $exited = [bool]$probe.exited
        $enterError = [string]$probe.enterError
        $exitError = [string]$probe.exitError
        Write-Output ("[web-smoke] Fullscreen supported=$supported entered=$entered " +
            "exited=$exited idle='$idleError' enter='$enterError' exit='$exitError'")
        if (-not $supported) {
            $fullscreenSkipReason = 'document.fullscreenEnabled=false（无头/权限策略不支持）'
            Write-Output "[web-smoke] SKIP: Fullscreen 未验证 —— $fullscreenSkipReason"
        } elseif ($idleError -notmatch '用户手势') {
            Write-Output "[web-smoke] FAIL: 无用户手势时 set_fullscreen 应明确拒绝，实际 '$idleError'"
            $fail++
        } elseif (-not $entered) {
            Write-Output "[web-smoke] FAIL: 真实点击后 canvas 未进入全屏（$enterError）"
            $fail++
        } elseif (-not $exited) {
            Write-Output "[web-smoke] FAIL: 退出全屏后 document.fullscreenElement 未清空（$exitError）"
            $fail++
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 17) 可选 WebGL2：真实实例场景 + 上下文恢复 + 有界像素对比 ----
    Write-Output '==> webgl.html（可选 WebGL2 实例化场景）'
    try {
        $webglUrl = "http://127.0.0.1:$port/webgl.html"
        $webglFlags = @('--enable-unsafe-swiftshader')
        $probe = Invoke-CdpProbe -Name 'webgl' -Url $webglUrl `
            -UrlFragment 'webgl.html' -Scale '1' -Mode 'webgl' -TimeoutMs 25000 `
            -NoDisableGpu -ExtraArgs $webglFlags
        $renderer = [string]$probe.renderer
        $webglFeature = [bool]$probe.webglFeature
        $webglError = [string]$probe.webglError
        $initialValue = [string]$probe.initialValue
        $typedValue = [string]$probe.typedValue
        $firstPlan = [string]$probe.firstPlan
        $sceneReady = [bool]$probe.webglSceneReady
        $sceneDisabled = [bool]$probe.webglSceneDisabled
        $sceneError = [string]$probe.webglSceneError
        $lastUpload = [string]$probe.lastUpload
        $lostEvents = [int]$probe.lostEvents
        $restoredEvents = [int]$probe.restoredEvents
        $webglRebuilds = [int]$probe.webglRebuilds
        $recoveredPlan = [string]$probe.recoveredPlan
        $gpuFrames = [int64]$probe.gpuFrames
        $gpuInstances = [int]$probe.gpuInstances
        $gpuDrawn = [int]$probe.gpuDrawnInstances
        $gpuBatches = [int]$probe.gpuBatches
        $gpuAtlasBytes = [int64]$probe.gpuAtlasBytes
        $gpuAtlasUploadsAfterLoss = [int64]$probe.gpuAtlasUploadsAfterLoss
        $gpuAtlasBytesTotal = [int64]$probe.gpuAtlasBytesTotal
        $gpuCheck = Get-WebGlRendererCheck -Probe $probe -Label 'webgl.html' `
            -AllowSoftware $allowSoftwareWebgl
        if ($gpuCheck.Software) {
            $nonReleaseReasons += "webgl.html WebGL 非硬件渲染：$($gpuCheck.Vendor) / $($gpuCheck.Renderer)"
        }

        if (-not $webglFeature) {
            Write-Output '[web-smoke] FAIL: webgl 包没有启用 webgl feature'
            $fail++
        } elseif ($renderer -ne 'webgl2') {
            if ($webglError -match '上下文不可用') {
                $webglSkipReason = "浏览器没有 WebGL2 上下文：$webglError"
                Write-Output "[web-smoke] SKIP: WebGL2 未验证 —— $webglSkipReason"
            } else {
                Write-Output ("[web-smoke] FAIL: 启用 webgl 后渲染器不是 webgl2：" +
                    "renderer=$renderer error=$webglError")
                $fail++
            }
        } elseif (-not $gpuCheck.Ok) {
            Write-Output "[web-smoke] FAIL: $($gpuCheck.Message)"
            $fail++
        } elseif (-not $sceneReady -or $sceneDisabled) {
            Write-Output ("[web-smoke] FAIL: WebGL2 实例化场景管线未就绪：" +
                "ready=$sceneReady disabled=$sceneDisabled error='$sceneError'")
            $fail++
        } elseif ($firstPlan -ne 'full') {
            Write-Output "[web-smoke] FAIL: WebGL 首帧应为 full，实际 $firstPlan"
            $fail++
        } elseif ([int]$probe.idleSkippedDelta -lt 1 -or
            [int]$probe.idleGpuDelta -ne 0 -or
            [int]$probe.idleUploadDelta -ne 0) {
            Write-Output ("[web-smoke] FAIL: 无脏区帧没有完全跳过 GPU 提交：" +
                "skipDelta=$($probe.idleSkippedDelta) " +
                "gpuDelta=$($probe.idleGpuDelta) " +
                "uploadDelta=$($probe.idleUploadDelta)")
            $fail++
        } elseif ($lastUpload -ne 'full') {
            Write-Output "[web-smoke] FAIL: WebGL 输入后应走完整 GPU 场景提交，实际 $lastUpload"
            $fail++
        } elseif ($gpuFrames -lt 2 -or $gpuInstances -le 0 -or
            $gpuDrawn -le 0 -or $gpuBatches -le 0 -or
            $gpuAtlasUploadsAfterLoss -le 0) {
            Write-Output ("[web-smoke] FAIL: GPU 场景提交统计不完整：" +
                "frames=$gpuFrames instances=$gpuInstances drawn=$gpuDrawn " +
                "batches=$gpuBatches atlasReuploads=$gpuAtlasUploadsAfterLoss " +
                "atlasTotal=$gpuAtlasBytesTotal")
            $fail++
        } elseif ($typedValue -ne "${initialValue}Z") {
            Write-Output "[web-smoke] FAIL: WebGL 页面输入链路不对：'$initialValue' -> '$typedValue'"
            $fail++
        } elseif ([int]$probe.canvasWidth -le 0 -or [int]$probe.canvasHeight -le 0) {
            Write-Output ("[web-smoke] FAIL: WebGL canvas 尺寸非法：" +
                "$($probe.canvasWidth)x$($probe.canvasHeight)")
            $fail++
        } elseif ($lostEvents -lt 1 -or $restoredEvents -lt 1) {
            Write-Output ("[web-smoke] FAIL: WebGL 上下文丢失/恢复事件未完整触发：" +
                "lost=$lostEvents restored=$restoredEvents")
            $fail++
        } elseif ($webglRebuilds -lt 1 -or $recoveredPlan -ne 'full') {
            Write-Output ("[web-smoke] FAIL: WebGL 恢复后未重建资源并整帧重传：" +
                "rebuilds=$webglRebuilds plan=$recoveredPlan")
            $fail++
        } else {
            if ($gpuCheck.Software) {
                Write-Output "[web-smoke] ALLOW-SOFTWARE: $($gpuCheck.Message)（显式允许）"
            }
            Write-Output ("[web-smoke] WebGL2 实测 renderer=$renderer dpr=$($probe.dpr) " +
                "gpu='$($gpuCheck.Vendor) / $($gpuCheck.Renderer)' " +
                "canvas=$($probe.canvasWidth)x$($probe.canvasHeight) " +
                "first=$firstPlan idleSkip=+$($probe.idleSkippedDelta) " +
                "gpuFrames=$gpuFrames instances=$gpuInstances drawn=$gpuDrawn " +
                "batches=$gpuBatches atlasBytes=$gpuAtlasBytes " +
                "atlasReuploads=$gpuAtlasUploadsAfterLoss atlasTotal=$gpuAtlasBytesTotal " +
                "input=$lastUpload " +
                "lost=$lostEvents restored=$restoredEvents rebuilds=$webglRebuilds " +
                "recovered=$recoveredPlan " +
                "text='$initialValue'->'$typedValue'")

            # 上下文丢失前 / 恢复后截图：GPU 与 CPU 字形抗锯齿允许少量差异，
            # 但探针绿不代表画布真的恢复，必须确认画面仍完整可见。
            $beforeLossShot = Join-Path $root ("target\" + [string]$probe.beforeLossShot)
            $afterRestoreShot = Join-Path $root ("target\" + [string]$probe.afterRestoreShot)
            if (-not (Test-Path $beforeLossShot) -or -not (Test-Path $afterRestoreShot)) {
                Write-Output '[web-smoke] FAIL: WebGL 上下文恢复前后截图没有产出'
                $fail++
            } else {
                & $py 'scripts\png-stats.py' $afterRestoreShot $beforeLossShot 3.0 2
                if ($LASTEXITCODE -ne 0) {
                    Write-Output '[web-smoke] FAIL: WebGL 上下文恢复后画面与丢失前差异过大'
                    $fail++
                } else {
                    Write-Output '[web-smoke] WebGL2 上下文恢复前后画面一致（允许 <=3% 显著差异，单通道容差 2）'
                }
            }

            # 同页 2D 基线 vs WebGL2：同 DOM、同 CSS、同字体、同输入。
            # 比较能抓住上下翻转、UV 错位、空白纹理与通道错误；字形边缘的
            # GPU gamma / SDF 抗锯齿与 CPU 光栅存在合理差异，因此不要求逐像素相等。
            $shot2d = Join-Path $root 'target\webgl-2d.png'
            $shotGl = Join-Path $root 'target\webgl2.png'
            $prof2d = Join-Path $root 'target\chrome-prof-webgl-2d'
            $profGl = Join-Path $root 'target\chrome-prof-webgl-gl'
            Remove-Item $shot2d, $shotGl -Force -ErrorAction SilentlyContinue
            Remove-Item $prof2d, $profGl -Recurse -Force -ErrorAction SilentlyContinue
            Invoke-Chrome -Url "${webglUrl}?renderer=2d" -Shot $shot2d -Profile $prof2d `
                -NoDisableGpu -ExtraArgs $webglFlags | Out-Null
            Invoke-Chrome -Url $webglUrl -Shot $shotGl -Profile $profGl `
                -NoDisableGpu -ExtraArgs $webglFlags | Out-Null

            if (-not (Test-Path $shotGl) -or -not (Test-Path $shot2d)) {
                Write-Output '[web-smoke] FAIL: WebGL/2D 截图没有产出'
                $fail++
            } else {
                & $py 'scripts\png-stats.py' $shotGl
                if ($LASTEXITCODE -ne 0) {
                    Write-Output '[web-smoke] FAIL: WebGL2 画面是空白的'
                    $fail++
                } else {
                    & $py 'scripts\png-stats.py' $shotGl $shot2d 3.0 2
                    if ($LASTEXITCODE -ne 0) {
                        Write-Output '[web-smoke] FAIL: WebGL2 与 2D 截图差异过大'
                        $fail++
                    } else {
                        Write-Output '[web-smoke] WebGL2 截图与 2D 基线一致（允许 <=3% 显著差异，单通道容差 2）'
                    }
                }
            }
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 17b) WebGL2 多纹理批次：真实驱动上的批次切片 + 2D 像素基线 ----
    Write-Output '==> webgl-batches.html（多纹理批次真实像素对拍）'
    try {
        $batchUrl = "http://127.0.0.1:$port/webgl-batches.html"
        $batchFlags = @('--enable-unsafe-swiftshader')
        $batchProbe = Invoke-CdpProbe -Name 'webgl-batches' -Url $batchUrl `
            -UrlFragment 'webgl-batches.html' -Scale '1' -Mode 'webgl' -TimeoutMs 30000 `
            -NoDisableGpu -ExtraArgs $batchFlags
        $batchRenderer = [string]$batchProbe.renderer
        $batchReady = [bool]$batchProbe.webglSceneReady
        $batchDisabled = [bool]$batchProbe.webglSceneDisabled
        $batchError = [string]$batchProbe.webglSceneError
        $batchBatches = [int]$batchProbe.gpuBatches
        $batchDrawn = [int]$batchProbe.gpuDrawnInstances
        $batchExpected = [int]$batchProbe.expectedMinBatches
        $batchInitial = [string]$batchProbe.initialValue
        $batchTyped = [string]$batchProbe.typedValue
        $batchGpuCheck = Get-WebGlRendererCheck -Probe $batchProbe `
            -Label 'webgl-batches.html' -AllowSoftware $allowSoftwareWebgl
        if ($batchGpuCheck.Software) {
            $nonReleaseReasons += "webgl-batches.html WebGL 非硬件渲染：$($batchGpuCheck.Vendor) / $($batchGpuCheck.Renderer)"
        }

        if ($batchRenderer -ne 'webgl2') {
            Write-Output "[web-smoke] FAIL: 多纹理批次页渲染器不是 webgl2：$batchRenderer"
            $fail++
        } elseif (-not $batchGpuCheck.Ok) {
            Write-Output "[web-smoke] FAIL: $($batchGpuCheck.Message)"
            $fail++
        } elseif (-not $batchReady -or $batchDisabled) {
            Write-Output ("[web-smoke] FAIL: 多纹理批次页场景未就绪：" +
                "ready=$batchReady disabled=$batchDisabled error='$batchError'")
            $fail++
        } elseif ($batchExpected -lt 5 -or $batchBatches -lt $batchExpected) {
            Write-Output ("[web-smoke] FAIL: 多纹理批次不足：" +
                "batches=$batchBatches expected>=$batchExpected")
            $fail++
        } elseif ($batchDrawn -le 0) {
            Write-Output "[web-smoke] FAIL: 多纹理批次页没有实际绘制实例：$batchDrawn"
            $fail++
        } elseif ($batchTyped -ne "${batchInitial}Z") {
            Write-Output "[web-smoke] FAIL: 多纹理批次页输入链路不对：'$batchInitial' -> '$batchTyped'"
            $fail++
        } else {
            if ($batchGpuCheck.Software) {
                Write-Output "[web-smoke] ALLOW-SOFTWARE: $($batchGpuCheck.Message)（显式允许）"
            }
            Write-Output ("[web-smoke] 多纹理批次实测 renderer=$batchRenderer " +
                "gpu='$($batchGpuCheck.Vendor) / $($batchGpuCheck.Renderer)' " +
                "batches=$batchBatches expected>=$batchExpected drawn=$batchDrawn " +
                "text='$batchInitial'->'$batchTyped'")

            $batch2d = Join-Path $root 'target\webgl-batches-2d.png'
            $batchGl = Join-Path $root 'target\webgl-batches-gl.png'
            $batchProf2d = Join-Path $root 'target\chrome-prof-webgl-batches-2d'
            $batchProfGl = Join-Path $root 'target\chrome-prof-webgl-batches-gl'
            Remove-Item $batch2d, $batchGl -Force -ErrorAction SilentlyContinue
            Remove-Item $batchProf2d, $batchProfGl -Recurse -Force -ErrorAction SilentlyContinue
            Invoke-Chrome -Url "${batchUrl}?renderer=2d" -Shot $batch2d -Profile $batchProf2d `
                -NoDisableGpu -ExtraArgs $batchFlags | Out-Null
            Invoke-Chrome -Url $batchUrl -Shot $batchGl -Profile $batchProfGl `
                -NoDisableGpu -ExtraArgs $batchFlags | Out-Null

            if (-not (Test-Path $batchGl) -or -not (Test-Path $batch2d)) {
                Write-Output '[web-smoke] FAIL: 多纹理批次截图没有产出'
                $fail++
            } else {
                & $py 'scripts\png-stats.py' $batchGl $batch2d 3.0 2
                if ($LASTEXITCODE -ne 0) {
                    Write-Output '[web-smoke] FAIL: 多纹理批次 WebGL2 与 2D 截图差异过大'
                    $fail++
                } else {
                    Write-Output '[web-smoke] 多纹理批次 WebGL2 截图与 2D 基线一致（<=3% 显著差异）'
                }
            }
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 18) 多 canvas / 多 runtime：输入、探针、ARIA 与生命周期隔离 ----
    Write-Output '==> multi.html（双 canvas 实例隔离 / 销毁 / 重挂载）'
    try {
        $multiUrl = "http://127.0.0.1:$port/multi.html"
        $probe = Invoke-CdpProbe -Name 'multi' -Url $multiUrl `
            -UrlFragment 'multi.html' -Scale '1' -Mode 'multi' -TimeoutMs 30000

        $leftInput = $probe.leftInput
        $rightInput = $probe.rightInput
        $leftBefore = $probe.aria.leftBefore
        $rightBefore = $probe.aria.rightBefore
        $leftFocused = $probe.aria.leftFocused
        $rightIdle = $probe.aria.rightIdle
        $rightFocused = $probe.aria.rightFocused
        $leftAfterRightFocus = $probe.aria.leftAfterRightFocus
        $left2 = $probe.aria.left2
        $liveIsolation = $probe.liveIsolation
        $dispose = $probe.dispose
        $remount = $probe.remount
        $multiProblem = ''

        if ([bool]$probe.duplicateRuntime.ok) {
            $multiProblem = '重复 runtime id 必须被拒绝'
        } elseif ([string]$probe.duplicateRuntime.error -notmatch 'runtime id') {
            $multiProblem = "重复 runtime id 错误不明确：$($probe.duplicateRuntime.error)"
        } elseif ([bool]$probe.duplicateCanvas.ok) {
            $multiProblem = '同一 canvas 重复挂载必须被拒绝'
        } elseif ([string]$probe.duplicateCanvas.error -notmatch 'canvas') {
            $multiProblem = "重复 canvas 错误不明确：$($probe.duplicateCanvas.error)"
        } elseif ([string]$leftInput.typed -ne "$([string]$leftInput.initial)Z") {
            $multiProblem = "left 输入未生效：'$($leftInput.initial)' -> '$($leftInput.typed)'"
        } elseif ([string]$leftInput.rightUnchanged -ne [string]$rightInput.initial) {
            $multiProblem = "left 输入污染了 right：'$($leftInput.rightUnchanged)'"
        } elseif ([string]$leftInput.activeId -ne 'y901-ime-left') {
            $multiProblem = "left 焦点应属于 y901-ime-left，实际 '$($leftInput.activeId)'"
        } elseif ([int]$leftInput.eventDelta.keyDown -ne 1 -or
            [int]$leftInput.eventDelta.keyUp -ne 1 -or
            [int]$leftInput.eventDelta.rightKeyDown -ne 0 -or
            [int]$leftInput.eventDelta.rightKeyUp -ne 0) {
            $multiProblem = "left 事件探针串台：$($leftInput.eventDelta | ConvertTo-Json -Compress)"
        } elseif ([string]$rightInput.typed -ne "$([string]$rightInput.initial)Y") {
            $multiProblem = "right 输入未生效：'$($rightInput.initial)' -> '$($rightInput.typed)'"
        } elseif ([string]$rightInput.leftUnchanged -ne [string]$leftInput.typed) {
            $multiProblem = "right 输入污染了 left：'$($rightInput.leftUnchanged)'"
        } elseif ([string]$rightInput.activeId -ne 'y901-ime-right') {
            $multiProblem = "right 焦点应属于 y901-ime-right，实际 '$($rightInput.activeId)'"
        } elseif ([int]$rightInput.eventDelta.keyDown -ne 1 -or
            [int]$rightInput.eventDelta.keyUp -ne 1 -or
            [int]$rightInput.eventDelta.leftKeyDown -ne 0 -or
            [int]$rightInput.eventDelta.leftKeyUp -ne 0) {
            $multiProblem = "right 事件探针串台：$($rightInput.eventDelta | ConvertTo-Json -Compress)"
        } elseif ([string]$leftBefore.userDomId -ne 'y901-a11y-left-user-in') {
            $multiProblem = "left ARIA 节点被双重前缀：$($leftBefore.userDomId)"
        } elseif ([string]$rightBefore.userDomId -ne 'y901-a11y-right-user-in') {
            $multiProblem = "right ARIA 节点被双重前缀：$($rightBefore.userDomId)"
        } elseif ([string]$leftBefore.historyTarget -ne 'y901-a11y-left-history_u23_r0c0') {
            $multiProblem = "left aria-activedescendant 命名空间错误：$($leftBefore.historyTarget)"
        } elseif ([string]$rightBefore.historyTarget -ne 'y901-a11y-right-history_u23_r0c0') {
            $multiProblem = "right aria-activedescendant 命名空间错误：$($rightBefore.historyTarget)"
        } elseif (-not [bool]$leftBefore.activeDescendantValid -or
            -not [bool]$rightBefore.activeDescendantValid) {
            $multiProblem = 'ARIA IDREF 指向了本实例容器之外'
        } elseif ([int]$leftBefore.htmlIdCount -ne [int]$leftBefore.count -or
            [int]$leftBefore.uniqueHtmlIdCount -ne [int]$leftBefore.count) {
            $multiProblem = 'left ARIA 节点 HTML id 缺失或重复'
        } elseif ([int]$rightBefore.htmlIdCount -ne [int]$rightBefore.count -or
            [int]$rightBefore.uniqueHtmlIdCount -ne [int]$rightBefore.count) {
            $multiProblem = 'right ARIA 节点 HTML id 缺失或重复'
        } elseif (-not [bool]$liveIsolation.tamper.ok -or
            -not [bool]$liveIsolation.distinctIds -or
            [string]$liveIsolation.tamper.leftId -ne 'y901-live-left' -or
            [string]$liveIsolation.tamper.rightId -ne 'y901-live-right' -or
            [string]$liveIsolation.tamper.leftParentId -ne 'y901-a11y-left' -or
            [string]$liveIsolation.tamper.rightParentId -ne 'y901-a11y-right' -or
            -not [bool]$liveIsolation.tamper.leftDirectChild -or
            -not [bool]$liveIsolation.tamper.rightDirectChild -or
            [string]$liveIsolation.left.id -ne 'y901-live-left' -or
            [string]$liveIsolation.right.id -ne 'y901-live-right' -or
            [string]$liveIsolation.left.text -ne '' -or
            [string]$liveIsolation.right.text -ne '' -or
            -not [bool]$liveIsolation.left.directChild -or
            -not [bool]$liveIsolation.right.directChild) {
            $multiProblem = "多实例 live region 命名空间/文本隔离错误：$($liveIsolation | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$leftFocused.userFocused -or
            [int]$leftFocused.focusedCount -ne 1 -or
            [string]$leftFocused.userValue -ne [string]$leftInput.typed) {
            $multiProblem = "left ARIA 焦点/文本未同步：$($leftFocused | ConvertTo-Json -Compress)"
        } elseif ([int]$rightIdle.focusedCount -ne 0) {
            $multiProblem = 'left 聚焦时 right ARIA 不应有焦点'
        } elseif (-not [bool]$rightFocused.userFocused -or
            [int]$rightFocused.focusedCount -ne 1 -or
            [string]$rightFocused.userValue -ne [string]$rightInput.typed) {
            $multiProblem = "right ARIA 焦点/文本未同步：$($rightFocused | ConvertTo-Json -Compress)"
        } elseif ([int]$leftAfterRightFocus.focusedCount -ne 1 -or
            [string]$leftAfterRightFocus.userValue -ne [string]$leftInput.typed) {
            $multiProblem = "right 聚焦后 left ARIA 独立状态错误：$($leftAfterRightFocus | ConvertTo-Json -Compress)"
        } elseif (-not [bool]$dispose.ok -or -not [bool]$dispose.leftProbeGone) {
            $multiProblem = "销毁 left 后探针仍可访问：$($dispose.leftProbeError)"
        } elseif (-not [bool]$dispose.canvasStayed -or -not [bool]$dispose.imeGone -or
            -not [bool]$dispose.ariaGone) {
            $multiProblem = '销毁 left 应保留 canvas，但移除本实例 IME/ARIA'
        } elseif ([string]$dispose.rightValue -ne "$([string]$rightInput.typed)Q") {
            $multiProblem = "销毁 left 后 right 输入失败：$($dispose.rightValue)"
        } elseif (-not [bool]$remount.ok) {
            $multiProblem = "left canvas 重挂载失败：$($remount.error)"
        } elseif ([string]$remount.typed -ne "$([string]$remount.initial)X") {
            $multiProblem = "left2 输入未生效：'$($remount.initial)' -> '$($remount.typed)'"
        } elseif ([string]$remount.rightUnchanged -ne [string]$dispose.rightValue) {
            $multiProblem = "left2 输入污染了 right：'$($remount.rightUnchanged)'"
        } elseif (-not [bool]$remount.ime2 -or -not [bool]$remount.aria2 -or
            -not [bool]$remount.oldImeGone -or -not [bool]$remount.oldAriaGone) {
            $multiProblem = '重挂载后的 IME/ARIA 生命周期不正确'
        } elseif ([string]$left2.userDomId -ne 'y901-a11y-left2-user-in' -or
            [string]$left2.historyTarget -ne 'y901-a11y-left2-history_u23_r0c0' -or
            [int]$left2.focusedCount -ne 1) {
            $multiProblem = "left2 ARIA 命名空间/焦点错误：$($left2 | ConvertTo-Json -Compress)"
        }

        if ($multiProblem) {
            Write-Output "[web-smoke] FAIL: $multiProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] 多实例实测 left='$($leftInput.initial)'->'$($leftInput.typed)' " +
                "right='$($rightInput.initial)'->'$($rightInput.typed)' " +
                "aria=$($leftBefore.count)/$($rightBefore.count) 节点 " +
                "live=$($liveIsolation.left.id)/$($liveIsolation.right.id) " +
                "dispose=OK remount='$($remount.initial)'->'$($remount.typed)' " +
                "left2-aria=$($left2.count) 节点")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 19) 非安全上下文 / 剪贴板权限拒绝：降级必须安静且可用 ----
    Write-Output '==> 剪贴板降级（非安全上下文 + 权限拒绝）'
    try {
        $insecureUrl = "http://y901.test:$port/interaction.html"
        $insecure = Invoke-CdpProbe -Name 'clipboard-insecure' -Url $insecureUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'clipboardnonsecure' `
            -TimeoutMs 30000 -ExtraArgs @(
                '--host-resolver-rules="MAP y901.test 127.0.0.1"',
                '--no-proxy-server'
            )
        $insecureProblem = ''
        if ([bool]$insecure.secureContext) {
            $insecureProblem = 'y901.test 被误判为安全上下文'
        } elseif ([bool]$insecure.navigatorClipboard) {
            $insecureProblem = '非安全上下文仍暴露 navigator.clipboard'
        } elseif (-not [bool]$insecure.execCommand) {
            $insecureProblem = '非安全上下文缺少 execCommand 回退'
        } elseif ([string]$insecure.forcedFailure.cached -ne 'admin') {
            $insecureProblem = "强制写失败后缓存未更新：$($insecure.forcedFailure.cached)"
        } elseif (@($insecure.forcedFailure.asyncProbe.unhandledRejections).Count -gt 0) {
            $insecureProblem = "强制写失败泄漏未处理拒绝：$($insecure.forcedFailure.asyncProbe.unhandledRejections | ConvertTo-Json -Compress)"
        } elseif ([string]$insecure.roundTrip.marker -eq '' -or
            [string]$insecure.roundTrip.clipboardOut -ne 'admin' -or
            [string]$insecure.roundTrip.externalPasted -ne 'admin' -or
            [string]$insecure.roundTrip.clipboardIn -ne [string]$insecure.roundTrip.marker) {
            $insecureProblem = "非安全上下文双向回环失败：$($insecure.roundTrip | ConvertTo-Json -Compress)"
        }
        if ($insecureProblem) {
            Write-Output "[web-smoke] FAIL: $insecureProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] 非安全上下文实测 secure=false clipboard=缺失 " +
                "execCommand=可用 forced-cache=admin roundtrip=admin/$($insecure.roundTrip.marker)")
        }

        $denied = Invoke-CdpProbe -Name 'clipboard-denied' `
            -Url "http://127.0.0.1:$port/interaction.html" `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'clipboarddenied' `
            -TimeoutMs 30000
        if (-not [bool]$denied.permissionDenied) {
            $clipboardPermissionSkipReason =
                "Chrome 无法通过 CDP 拒绝 clipboard-read/write（$($denied.permissionSetup.errors -join '; ')），未冒充通过"
            Write-Output "[web-smoke] SKIP: $clipboardPermissionSkipReason"
        } else {
            $deniedProblem = ''
            if (-not [bool]$denied.secureContext -or -not [bool]$denied.navigatorClipboard) {
                $deniedProblem = '权限拒绝探针没有运行在带 clipboard API 的安全上下文'
            } elseif ([int]$denied.forcedFailure.asyncProbe.writeTextCalls -lt 1) {
                $deniedProblem = '权限拒绝后没有调用 navigator.clipboard.writeText'
            } elseif (([int]$denied.forcedFailure.asyncProbe.writeTextRejections +
                [int]$denied.forcedFailure.asyncProbe.writeTextSyncErrors) -lt 1) {
                $deniedProblem = '权限拒绝后 writeText 没有明确失败'
            } elseif (@($denied.forcedFailure.asyncProbe.unhandledRejections).Count -gt 0) {
                $deniedProblem = "权限拒绝泄漏未处理拒绝：$($denied.forcedFailure.asyncProbe.unhandledRejections | ConvertTo-Json -Compress)"
            } elseif ([string]$denied.forcedFailure.cached -ne 'admin') {
                $deniedProblem = "权限拒绝后框架缓存未更新：$($denied.forcedFailure.cached)"
            } elseif ([string]$denied.roundTrip.marker -eq '' -or
                [string]$denied.roundTrip.clipboardOut -ne 'admin' -or
                [string]$denied.roundTrip.externalPasted -ne 'admin' -or
                [string]$denied.roundTrip.clipboardIn -ne [string]$denied.roundTrip.marker) {
                $deniedProblem = "权限拒绝后 execCommand 回环失败：$($denied.roundTrip | ConvertTo-Json -Compress)"
            }
            if ($deniedProblem) {
                Write-Output "[web-smoke] FAIL: $deniedProblem"
                $fail++
            } else {
                Write-Output ("[web-smoke] 权限拒绝实测 read/write=denied " +
                    "writeText=$($denied.forcedFailure.asyncProbe.writeTextCalls)次 " +
                    "sync-fail=$($denied.forcedFailure.asyncProbe.writeTextSyncErrors) " +
                    "async-reject=$($denied.forcedFailure.asyncProbe.writeTextRejections) " +
                    "unhandled=0 roundtrip=admin/$($denied.roundTrip.marker)")
            }
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 20) 开发者统一调试快照：聚合诊断 + 按需阶段统计 ----
    Write-Output '==> debug.html（开发者统一诊断快照 + 按需帧统计）'
    try {
        $debugSnap = Invoke-CdpProbe -Name 'debug' `
            -Url "http://127.0.0.1:$port/debug.html" `
            -UrlFragment 'debug.html' -Scale '1' -Mode 'debug' -TimeoutMs 20000 `
            -AssertDebugBundle
        $debugProblem = ''
        if ([int]$debugSnap.schemaVersion -ne 1) {
            $debugProblem = "调试快照 schema 错误：$($debugSnap.schemaVersion)"
        } elseif ([string]$debugSnap.runtimeId -ne 'dev') {
            $debugProblem = "调试实例 id 错误：$($debugSnap.runtimeId)"
        } elseif ([string]$debugSnap.renderer -ne '2d') {
            $debugProblem = "默认 pkg 渲染器应为 2d，实际：$($debugSnap.renderer)"
        } elseif ([int]$debugSnap.nodeCount -le 0) {
            $debugProblem = "调试快照没有语义树节点：$($debugSnap.nodeCount)"
        } elseif (-not [bool]$debugSnap.statsEnabled -or -not [bool]$debugSnap.statsAvailable) {
            $debugProblem = '调试页没有交付按需帧统计'
        } elseif (-not (Test-Y901JsonNumber $debugSnap.totalFrameUs)) {
            $debugProblem = "缺少 total_frame 阶段：$($debugSnap.totalFrameUs)"
        } elseif ([int]$debugSnap.frameSequence -le 0) {
            $debugProblem = "帧序号没有推进：$($debugSnap.frameSequence)"
        } elseif ([int]$debugSnap.wheelDelta -lt 1) {
            $debugProblem = "原始输入没有记录滚轮：delta=$($debugSnap.wheelDelta)"
        } elseif (-not [bool]$debugSnap.disabledCleared) {
            $debugProblem = '关闭帧统计后旧样本没有被清空'
        } elseif (-not [bool]$debugSnap.reenabled) {
            $debugProblem = '重新开启帧统计后没有新样本'
        } elseif ([int]$debugSnap.runtimeCount -lt 1) {
            $debugProblem = '调试快照的 runtime 列表为空'
        } elseif ([int]$debugSnap.treeNodes -le 0) {
            $debugProblem = "节点树 API 为空：$($debugSnap.treeNodes)"
        } elseif ([int]$debugSnap.treeUiRows -le 0) {
            $debugProblem = "节点树面板没有渲染节点：$($debugSnap.treeUiRows)"
        } elseif ([int]$debugSnap.treeTagCount -le 0) {
            $debugProblem = "节点树没有生成标签：$($debugSnap.treeTagCount)"
        } elseif ([int]$debugSnap.treeRoleHits -le 0) {
            $debugProblem = "role: 查询没有命中：$($debugSnap.treeRoleHits)"
        } elseif ([int]$debugSnap.treeObjectHits -ne 1) {
            $debugProblem = "对象查询没有精确命中根节点：$($debugSnap.treeObjectHits)"
        } elseif ([int]$debugSnap.treePredicateHits -ne 1) {
            $debugProblem = "谓词查询没有精确命中根节点：$($debugSnap.treePredicateHits)"
        } elseif ([int]$debugSnap.treeApiFilterHits -ne 1 -or
            [int]$debugSnap.treeApiFilterRows -ne 1) {
            $debugProblem = "filterTree 没有过滤到根节点：hits=$($debugSnap.treeApiFilterHits) rows=$($debugSnap.treeApiFilterRows)"
        } elseif ([int]$debugSnap.treeScopedRows -le 0) {
            $debugProblem = "role: 面板过滤没有命中：$($debugSnap.treeScopedRows)"
        } elseif (-not [bool]$debugSnap.treeFilteredHidden) {
            $debugProblem = '节点树过滤没有隐藏不匹配项'
        } elseif (-not [bool]$debugSnap.treeFilteredRestored) {
            $debugProblem = '节点树过滤恢复后行数不一致'
        } elseif ([string]$debugSnap.treeSelectedId -ne 'save') {
            $debugProblem = "节点树没有选中 save：$($debugSnap.treeSelectedId)"
        } elseif (@($debugSnap.treeActionLabels) -notcontains 'click') {
            $debugProblem = "save 节点没有列出 click action：$($debugSnap.treeActionLabels -join ',')"
        } elseif ([string]$debugSnap.treeApiAction -ne 'redraw' -or
            [string]$debugSnap.treeApiCommand -ne 'save') {
            $debugProblem = ("API action 结果不对：" +
                "$($debugSnap.treeApiAction)/$($debugSnap.treeApiCommand)")
        } elseif ([int]$debugSnap.treeUiActionDelta -ne 1) {
            $debugProblem = "页面 action 按钮命令增量应为 1，实际：$($debugSnap.treeUiActionDelta)"
        } elseif (-not [bool]$debugSnap.treeInvalidRejected) {
            $debugProblem = '非法节点 / action 没有被安全拒绝'
        } elseif ([string]$debugSnap.treeTextAction -ne 'redraw' -or
            [string]$debugSnap.treeTextValue -ne 'admin-web-param') {
            $debugProblem = ("文本 set_text 带参派发不对：" +
                "$($debugSnap.treeTextAction)/$($debugSnap.treeTextValue)")
        } elseif ([string]$debugSnap.treeTableAction -ne 'relayout' -or
            [string]$debugSnap.treeTableValue -ne 'row 2' -or
            [int]$debugSnap.treeTableSelected -ne 2) {
            $debugProblem = ("表格 select_row 带参派发不对：" +
                "$($debugSnap.treeTableAction)/$($debugSnap.treeTableValue)/" +
                "$($debugSnap.treeTableSelected)")
        } elseif (-not [bool]$debugSnap.treeArgsRejected -or
            -not [bool]$debugSnap.treeArgsNoSideEffect) {
            $debugProblem = '缺参 / 错类型 / 非法 JSON 没有被无副作用拒绝'
        } elseif ([string]$debugSnap.treeUiTextValue -ne 'admin-ui-param' -or
            [string]$debugSnap.treeUiTextSelected -ne 'user-in') {
            $debugProblem = ("页面带参 action 结果不对：" +
                "$($debugSnap.treeUiTextValue)/$($debugSnap.treeUiTextSelected)")
        } elseif ([int]$debugSnap.traceCapacity -le 0) {
            $debugProblem = "事件轨迹容量无效：$($debugSnap.traceCapacity)"
        } elseif (-not [bool]$debugSnap.traceEvicted) {
            $debugProblem = '事件轨迹没有按容量淘汰旧条目'
        } elseif (-not [bool]$debugSnap.traceCleared) {
            $debugProblem = '事件 / 命令轨迹没有被清空'
        }
        if ($debugProblem) {
            Write-Output "[web-smoke] FAIL: $debugProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] 开发者调试实测 schema=1 runtime=dev renderer=2d " +
                "nodes=$($debugSnap.nodeCount) frame=$($debugSnap.frameSequence) " +
                "total_frame=$($debugSnap.totalFrameUs)us wheel+=$($debugSnap.wheelDelta) " +
                "stats-off-clear=OK stats-on-again=OK runtimes=$($debugSnap.runtimeCount) " +
                "tree=$($debugSnap.treeRoot) tree-nodes=$($debugSnap.treeNodes) " +
                "tree-rows=$($debugSnap.treeUiRows) tree-tags=$($debugSnap.treeTagCount) " +
                "tree-query=$($debugSnap.treeRoleHits)/$($debugSnap.treeScopedRows) tree-filter=OK " +
                "tree-action=$($debugSnap.treeSelectedId):click/$($debugSnap.treeApiAction) " +
                "tree-ui-action=+$($debugSnap.treeUiActionDelta) tree-invalid=rejected " +
                "tree-param=$($debugSnap.treeTextAction),$($debugSnap.treeTableAction) " +
                "tree-row=$($debugSnap.treeTableSelected) tree-args-invalid=rejected " +
                "tree-ui-param=$($debugSnap.treeUiTextValue) " +
                "trace-cap=$($debugSnap.traceCapacity) trace-evict=OK trace-clear=OK " +
                "bundle-schema=$($debugSnap.bundleSchemaVersion) " +
                "bundle-text-included=$($debugSnap.bundleTextIncluded) " +
                "bundle-inspector-open=$($debugSnap.bundleInspectorOpen) " +
                "bundle-secret-absent=$($debugSnap.bundleSecretAbsent)")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 20b) 真实快捷键 actionTrace：Ctrl+S 命中 / repeat 抑制 / 默认动作闸门 ----
    Write-Output '==> debug.html（真实 Ctrl+S shortcut actionTrace）'
    try {
        $shortcutSnap = Invoke-CdpProbe -Name 'debug-trace' `
            -Url "http://127.0.0.1:$port/debug.html" `
            -UrlFragment 'debug.html' -Scale '1' -Mode 'debug-trace' -TimeoutMs 45000
        $shortcutTrace = $shortcutSnap.shortcutTrace
        $saveShortcut = $shortcutTrace.save
        $repeatShortcut = $shortcutTrace.repeat
        $shortcutGate = $shortcutSnap.defaultActionGate
        $shortcutProblem = ''
        if ($null -eq $shortcutTrace) {
            $shortcutProblem = '缺少 shortcutTrace 结果小节'
        } elseif ($shortcutTrace.enabled -isnot [bool] -or
            -not [bool]$shortcutTrace.enabled) {
            $shortcutProblem = "shortcutTrace.enabled 应为 true，实际：$($shortcutTrace.enabled)"
        } elseif ([string]$saveShortcut.binding -cne 'Ctrl+S') {
            $shortcutProblem = "shortcut save.binding 应为 Ctrl+S，实际：$($saveShortcut.binding)"
        } elseif ($saveShortcut.dispatched -isnot [bool] -or
            -not [bool]$saveShortcut.dispatched) {
            $shortcutProblem = "shortcut save.dispatched 应为 true，实际：$($saveShortcut.dispatched)"
        } elseif ($null -ne $saveShortcut.suppressedReason) {
            $shortcutProblem = "shortcut save.suppressedReason 应为 null，实际：$($saveShortcut.suppressedReason)"
        } elseif ([string]$saveShortcut.commandName -cne 'save') {
            $shortcutProblem = "shortcut save.commandName 应为 save，实际：$($saveShortcut.commandName)"
        } elseif ($saveShortcut.commandHasArgs -isnot [bool] -or
            [bool]$saveShortcut.commandHasArgs) {
            $shortcutProblem = "shortcut save.commandHasArgs 应为 false，实际：$($saveShortcut.commandHasArgs)"
        } elseif ([string]$repeatShortcut.category -cne 'keyRepeat') {
            $shortcutProblem = "shortcut repeat.category 应为 keyRepeat，实际：$($repeatShortcut.category)"
        } elseif ($repeatShortcut.dispatched -isnot [bool] -or
            [bool]$repeatShortcut.dispatched) {
            $shortcutProblem = "shortcut repeat.dispatched 应为 false，实际：$($repeatShortcut.dispatched)"
        } elseif ([string]$repeatShortcut.suppressedReason -cne 'repeatDisabled') {
            $shortcutProblem = ("shortcut repeat.suppressedReason 应为 repeatDisabled，" +
                "实际：$($repeatShortcut.suppressedReason)")
        } elseif (-not (Test-Y901JsonNumber $repeatShortcut.commandDelta) -or
            [int]$repeatShortcut.commandDelta -ne 1) {
            $shortcutProblem = "shortcut repeat.commandDelta 应为 1，实际：$($repeatShortcut.commandDelta)"
        } elseif ($shortcutTrace.argsLeaked -isnot [bool] -or
            [bool]$shortcutTrace.argsLeaked) {
            $shortcutProblem = "shortcutTrace.argsLeaked 应为 false，实际：$($shortcutTrace.argsLeaked)"
        } elseif ($shortcutTrace.domRowsTextOnly -isnot [bool] -or
            -not [bool]$shortcutTrace.domRowsTextOnly) {
            $shortcutProblem = ("shortcutTrace.domRowsTextOnly 应为 true，" +
                "实际：$($shortcutTrace.domRowsTextOnly)")
        } elseif ($shortcutGate.savePrevented -isnot [bool] -or
            -not [bool]$shortcutGate.savePrevented) {
            $shortcutProblem = "defaultActionGate.savePrevented 应为 true，实际：$($shortcutGate.savePrevented)"
        } elseif ($shortcutGate.unregisteredPrevented -isnot [bool] -or
            [bool]$shortcutGate.unregisteredPrevented) {
            $shortcutProblem = ("defaultActionGate.unregisteredPrevented 应为 false，" +
                "实际：$($shortcutGate.unregisteredPrevented)")
        } elseif ($shortcutGate.repeatedSave.seen -isnot [bool] -or
            -not [bool]$shortcutGate.repeatedSave.seen) {
            $shortcutProblem = ("defaultActionGate.repeatedSave.seen 应为 true，" +
                "实际：$($shortcutGate.repeatedSave.seen)")
        } elseif ($shortcutGate.repeatedSave.defaultPrevented -isnot [bool] -or
            -not [bool]$shortcutGate.repeatedSave.defaultPrevented) {
            $shortcutProblem = ("defaultActionGate.repeatedSave.defaultPrevented 应为 true，" +
                "实际：$($shortcutGate.repeatedSave.defaultPrevented)")
        } elseif ($shortcutGate.textPastePrevented -isnot [bool] -or
            [bool]$shortcutGate.textPastePrevented) {
            $shortcutProblem = ("defaultActionGate.textPastePrevented 应为 false，" +
                "实际：$($shortcutGate.textPastePrevented)")
        }
        if ($shortcutProblem) {
            Write-Output "[web-smoke] FAIL: $shortcutProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] shortcut trace Ctrl+S binding=$($saveShortcut.binding) " +
                "dispatched=$([bool]$saveShortcut.dispatched) " +
                "repeat=$([string]$repeatShortcut.category) " +
                "suppressed=$([string]$repeatShortcut.suppressedReason) " +
                "command-delta=$($repeatShortcut.commandDelta) " +
                "args-leaked=$([bool]$shortcutTrace.argsLeaked) " +
                "dom-text-only=$([bool]$shortcutTrace.domRowsTextOnly) " +
                "gate=save:$([bool]$shortcutGate.savePrevented)," +
                "unregistered:$([bool]$shortcutGate.unregisteredPrevented)," +
                "repeat:$([bool]$shortcutGate.repeatedSave.seen)/" +
                "$([bool]$shortcutGate.repeatedSave.defaultPrevented)," +
                "paste:$([bool]$shortcutGate.textPastePrevented)")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 20c) Tab 离开 canvas + 修饰导航键不被吞 ----
    Write-Output '==> debug.html（Tab 离开 canvas + 修饰导航键）'
    try {
        $tabExit = Invoke-CdpProbe -Name 'tab-exit' `
            -Url "http://127.0.0.1:$port/debug.html" `
            -UrlFragment 'debug.html' -Scale '1' -Mode 'tab-exit' -TimeoutMs 45000
        $tabExitProblem = ''
        $navEvents = @()
        $tabPath = @()
        $focusableOrder = @()
        $autoRepeatPath = @()
        $autoRepeatActiveIds = @()
        if ($null -ne $tabExit -and $null -ne $tabExit.navEvents) {
            $navEvents = @($tabExit.navEvents)
        }
        if ($null -ne $tabExit -and $null -ne $tabExit.tabPath) {
            $tabPath = @($tabExit.tabPath)
        }
        if ($null -ne $tabExit -and $null -ne $tabExit.focusableOrder) {
            $focusableOrder = @($tabExit.focusableOrder)
        }
        if ($null -ne $tabExit -and $null -ne $tabExit.autoRepeatPath) {
            $autoRepeatPath = @($tabExit.autoRepeatPath)
        }
        if ($null -ne $tabExit -and $null -ne $tabExit.autoRepeatActiveIds) {
            $autoRepeatActiveIds = @($tabExit.autoRepeatActiveIds)
        }
        $autoRepeatExpectedPath = @()
        $autoRepeatStartIndex = -1
        $saveIndex = -1
        for ($i = 0; $i -lt $focusableOrder.Count; $i++) {
            $focusableId = [string]$focusableOrder[$i]
            if ($null -ne $tabExit -and
                $focusableId -ceq [string]$tabExit.autoRepeatStartId) {
                $autoRepeatStartIndex = $i
            }
            if ($focusableId -ceq 'save') { $saveIndex = $i }
        }
        if ($autoRepeatStartIndex -ge 0 -and $saveIndex -ge 0) {
            for ($i = $autoRepeatStartIndex + 1; $i -le $saveIndex; $i++) {
                $autoRepeatExpectedPath += [string]$focusableOrder[$i]
            }
        }
        $altNav = $null
        $ctrlNav = $null
        foreach ($navEvent in $navEvents) {
            if ($null -eq $navEvent) { continue }
            if ([string]$navEvent.key -ceq 'ArrowLeft' -and [bool]$navEvent.altKey) {
                $altNav = $navEvent
            } elseif ([string]$navEvent.key -ceq 'PageUp' -and [bool]$navEvent.ctrlKey) {
                $ctrlNav = $navEvent
            }
        }
        if ($null -eq $tabExit) {
            $tabExitProblem = 'tab-exit 探针没有返回结果'
        } elseif ([string]$tabExit.mode -cne 'tab-exit') {
            $tabExitProblem = "tab-exit mode 错误：$($tabExit.mode)"
        } elseif ($tabExit.pass -isnot [bool] -or -not [bool]$tabExit.pass) {
            $tabExitProblem = "tab-exit pass 应为 true，实际：$($tabExit.pass)"
        } elseif ([string]::IsNullOrWhiteSpace([string]$tabExit.targetId)) {
            $tabExitProblem = 'tab-exit 没有真实点击起点'
        } elseif ($tabPath.Count -lt 1) {
            $tabExitProblem = 'tab-exit tabPath 为空'
        } elseif ([string]::IsNullOrWhiteSpace([string]$tabExit.lastInsideId)) {
            $tabExitProblem = 'tab-exit 没有记录 lastInsideId'
        } elseif ([string]$tabPath[$tabPath.Count - 1] -cne [string]$tabExit.lastInsideId) {
            $tabExitProblem = ("tabPath 最后一项不是 lastInsideId：" +
                "last=$($tabPath[$tabPath.Count - 1]) " +
                "lastInside=$($tabExit.lastInsideId)")
        } elseif ([string]$tabExit.lastInsideId -cne [string]$tabExit.lastFocusableId) {
            $tabExitProblem = ("lastInsideId 不是实际最后可聚焦项：" +
                "$($tabExit.lastInsideId) != $($tabExit.lastFocusableId)")
        } elseif ($focusableOrder.Count -lt 1 -or
            [string]$focusableOrder[$focusableOrder.Count - 1] -cne [string]$tabExit.lastInsideId) {
            $tabExitProblem = ("实际可聚焦顺序最后一项与 lastInsideId 不一致：" +
                "order=$($focusableOrder -join ',') " +
                "lastInside=$($tabExit.lastInsideId)")
        } elseif ([string]$tabExit.autoRepeatStartId -cne [string]$tabExit.secondId) {
            $tabExitProblem = ("autoRepeat Tab 起点不是 secondId：" +
                "$($tabExit.autoRepeatStartId) != $($tabExit.secondId)")
        } elseif ([string]$tabExit.autoRepeatTargetId -cne 'save' -or
            $saveIndex -ne ($focusableOrder.Count - 2)) {
            $tabExitProblem = ("autoRepeat Tab 目标 save 不是实际倒数第二项：" +
                "target=$($tabExit.autoRepeatTargetId) index=$saveIndex " +
                "order=$($focusableOrder -join ',')")
        } elseif ($autoRepeatExpectedPath.Count -lt 3 -or
            ($autoRepeatPath -join ',') -ne ($autoRepeatExpectedPath -join ',')) {
            $tabExitProblem = ("autoRepeat Tab 路径不正确：" +
                "actual=$($autoRepeatPath -join ',') " +
                "expected=$($autoRepeatExpectedPath -join ',')")
        } elseif ($autoRepeatActiveIds.Count -ne $autoRepeatPath.Count -or
            @($autoRepeatActiveIds | Where-Object {
                [string]$_ -cne [string]$tabExit.expectedImeId
            }).Count -ne 0) {
            $tabExitProblem = ("autoRepeat Tab 时浏览器焦点离开 IME 代理：" +
                "active=$($autoRepeatActiveIds -join ',')")
        } elseif (-not (Test-Y901JsonNumber $tabExit.autoRepeatHostKeyDownDelta) -or
            [int]$tabExit.autoRepeatHostKeyDownDelta -ne 1) {
            $tabExitProblem = ("autoRepeat Tab 首按未进入 Host：keyDown +" +
                "$($tabExit.autoRepeatHostKeyDownDelta)")
        } elseif (-not (Test-Y901JsonNumber $tabExit.autoRepeatHostKeyRepeatDelta) -or
            [int]$tabExit.autoRepeatHostKeyRepeatDelta -ne ($autoRepeatPath.Count - 1)) {
            $tabExitProblem = ("autoRepeat Tab KeyRepeat 次数与路径不一致：" +
                "keyRepeat=+$($tabExit.autoRepeatHostKeyRepeatDelta) " +
                "path=$($autoRepeatPath -join ',')")
        } elseif ([string]$tabExit.rapidStartId -cne 'save') {
            $tabExitProblem = "快速双 Tab 起点不是 save：$($tabExit.rapidStartId)"
        } elseif (-not (Test-Y901JsonNumber $tabExit.rapidDispatchMs)) {
            $tabExitProblem = "快速双 Tab 没有记录派发耗时"
        } elseif ($tabExit.rapidPass -isnot [bool] -or -not [bool]$tabExit.rapidPass) {
            $tabExitProblem = "快速双 Tab rapidPass 应为 true，实际：$($tabExit.rapidPass)"
        } elseif ([string]$tabExit.rapidExitActiveId -cne [string]$tabExit.exitActiveId -or
            [string]$tabExit.rapidExpectedExitActiveId -cne [string]$tabExit.exitActiveId -or
            [string]$tabExit.rapidExitActiveTag -cne 'BUTTON') {
            $tabExitProblem = ("快速双 Tab 退出目标错误：" +
                "rapid=$($tabExit.rapidExitActiveId)/$($tabExit.rapidExitActiveTag) " +
                "expected=$($tabExit.exitActiveId)")
        } elseif ([int]$tabExit.rapidTreeFocusedCountAfterExit -ne 0 -or
            -not [string]::IsNullOrEmpty([string]$tabExit.rapidTreeFocusAfterExit)) {
            $tabExitProblem = ("快速双 Tab 后语义树焦点未清空：" +
                "focus=$($tabExit.rapidTreeFocusAfterExit) " +
                "count=$($tabExit.rapidTreeFocusedCountAfterExit)")
        } elseif ([string]::IsNullOrWhiteSpace([string]$tabExit.exitActiveId) -or
            [string]$tabExit.exitActiveId -ceq [string]$tabExit.expectedImeId -or
            [string]$tabExit.exitActiveId -ceq 'dev-canvas' -or
            [string]$tabExit.exitActiveTag -cne 'BUTTON') {
            $tabExitProblem = ("Tab 离开后焦点不在 canvas 外按钮：" +
                "id=$($tabExit.exitActiveId) tag=$($tabExit.exitActiveTag)")
        } elseif ([int]$tabExit.treeFocusedCountAfterExit -ne 0 -or
            -not [string]::IsNullOrEmpty([string]$tabExit.treeFocusAfterExit)) {
            $tabExitProblem = ("Tab 离开后语义树焦点未清空：" +
                "focus=$($tabExit.treeFocusAfterExit) " +
                "count=$($tabExit.treeFocusedCountAfterExit)")
        } elseif ([string]$tabExit.reenterActiveId -cne [string]$tabExit.expectedImeId) {
            $tabExitProblem = ("Shift+Tab 未回到 IME 代理：" +
                "$($tabExit.reenterActiveId) != $($tabExit.expectedImeId)")
        } elseif ([int]$tabExit.treeFocusedCountAfterReenter -ne 0 -or
            -not [string]::IsNullOrEmpty([string]$tabExit.treeFocusAfterReenter)) {
            $tabExitProblem = ("Shift+Tab 重新进入后恢复了旧树焦点：" +
                "focus=$($tabExit.treeFocusAfterReenter) " +
                "count=$($tabExit.treeFocusedCountAfterReenter)")
        } elseif ([string]::IsNullOrWhiteSpace([string]$tabExit.firstId) -or
            [string]::IsNullOrWhiteSpace([string]$tabExit.secondId) -or
            [string]$tabExit.firstId -ceq [string]$tabExit.secondId) {
            $tabExitProblem = ("重新进入后的 Tab 顺序无效：" +
                "first=$($tabExit.firstId) second=$($tabExit.secondId)")
        } elseif ([string]$tabExit.treeFocusAfterFirst -cne [string]$tabExit.firstId) {
            $tabExitProblem = ("第一次 Tab 未进入实际树首项：" +
                "$($tabExit.treeFocusAfterFirst) != $($tabExit.firstId)")
        } elseif ([string]$tabExit.treeFocusAfterSecond -cne [string]$tabExit.secondId) {
            $tabExitProblem = ("第二次 Tab 未进入实际树第二项：" +
                "$($tabExit.treeFocusAfterSecond) != $($tabExit.secondId)")
        } elseif ([string]$tabExit.treeFocusBeforeNav -cne [string]$tabExit.secondId) {
            $tabExitProblem = ("修饰导航键前焦点不是树第二项：" +
                "$($tabExit.treeFocusBeforeNav) != $($tabExit.secondId)")
        } elseif ($navEvents.Count -ne 2 -or $null -eq $altNav -or $null -eq $ctrlNav) {
            $tabExitProblem = ("navEvents 缺少 Alt+Left / Ctrl+PageUp：" +
                "$($tabExit.navEvents | ConvertTo-Json -Compress)")
        } elseif ($altNav.defaultPrevented -isnot [bool] -or
            [bool]$altNav.defaultPrevented -or
            $ctrlNav.defaultPrevented -isnot [bool] -or
            [bool]$ctrlNav.defaultPrevented) {
            $tabExitProblem = ("修饰导航键被 preventDefault：" +
                "alt=$($altNav.defaultPrevented) ctrl=$($ctrlNav.defaultPrevented)")
        } elseif (-not (Test-Y901JsonNumber $tabExit.hostKeyDownDelta) -or
            [int]$tabExit.hostKeyDownDelta -ne 0) {
            $tabExitProblem = ("修饰导航键进入了 UiTree：hostEvents.keyDown +" +
                "$($tabExit.hostKeyDownDelta)")
        } elseif (-not (Test-Y901JsonNumber $tabExit.popstateCount) -or
            [int]$tabExit.popstateCount -lt 1) {
            $tabExitProblem = ("Alt+Left 没有触发同页 popstate：" +
                "$($tabExit.popstateCount)")
        } elseif ([string]$tabExit.treeFocusBeforeNav -cne [string]$tabExit.treeFocusAfterNav) {
            $tabExitProblem = ("修饰导航键改变了树焦点：" +
                "$($tabExit.treeFocusBeforeNav) -> $($tabExit.treeFocusAfterNav)")
        } elseif ([string]$tabExit.valueBeforeNav -cne [string]$tabExit.valueAfterNav) {
            $tabExitProblem = ("修饰导航键改变了焦点值：" +
                "$($tabExit.valueBeforeNav) -> $($tabExit.valueAfterNav)")
        }
        if ($tabExitProblem) {
            Write-Output "[web-smoke] FAIL: $tabExitProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] Tab exit target=$($tabExit.targetId) " +
                "exit=$($tabExit.exitActiveId) tree-focus=cleared " +
                "path=$($tabPath -join '->') last=$($tabExit.lastInsideId) " +
                "repeat=$($autoRepeatPath -join '->') " +
                "keyRepeat=+$($tabExit.autoRepeatHostKeyRepeatDelta) " +
                "rapid=$($tabExit.rapidStartId)->$($tabExit.rapidExitActiveId) " +
                "rapidMs=$($tabExit.rapidDispatchMs) " +
                "reenter=$($tabExit.reenterActiveId) " +
                "tab-order=$($tabExit.firstId)->$($tabExit.secondId) " +
                "nav=unprevented host-keydown+$($tabExit.hostKeyDownDelta) " +
                "popstate=$($tabExit.popstateCount)")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    # ---- 21) Web Tick 心跳：Spinner / Skeleton 持续动画与上屏 ----
    Write-Output '==> ticks.html（Web Tick 心跳与动画像素变化）'
    try {
        $tickSnap = Invoke-CdpProbe -Name 'ticks' `
            -Url "http://127.0.0.1:$port/ticks.html" `
            -UrlFragment 'ticks.html' -Scale '1' -Mode 'tick' -TimeoutMs 20000
        $tickProblem = ''
        if ([string]$tickSnap.runtimeId -ne 'ticks') {
            $tickProblem = "Tick 实例 id 错误：$($tickSnap.runtimeId)"
        } elseif ([int]$tickSnap.tickSubscribers -lt 2) {
            $tickProblem = "wants_tick 订阅者不足：$($tickSnap.tickSubscribers)"
        } elseif ([int]$tickSnap.tickDelta -lt 5) {
            $tickProblem = "250ms 内 Tick 增长过少：+$($tickSnap.tickDelta)"
        } elseif ([int]$tickSnap.frameDelta -lt 5) {
            $tickProblem = "250ms 内帧数增长过少：+$($tickSnap.frameDelta)"
        } elseif ([int]$tickSnap.uploadDelta -lt 5) {
            $tickProblem = "动画帧没有持续上屏：uploadedFrames +$($tickSnap.uploadDelta)"
        } elseif ([int]$tickSnap.tickPeriodMs -ne 16) {
            $tickProblem = "有订阅者时 Tick 节拍应为 16ms：$($tickSnap.tickPeriodMs)"
        } elseif (-not [bool]$tickSnap.digestChanged) {
            $tickProblem = "Tick 后 canvas 像素没有变化：$($tickSnap.digests)"
        }
        if ($tickProblem) {
            Write-Output "[web-smoke] FAIL: $tickProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] Tick 心跳实测 subscribers=$($tickSnap.tickSubscribers) " +
                "ticks=$($tickSnap.ticks)(+$($tickSnap.tickDelta)) " +
                "frames=+$($tickSnap.frameDelta) uploads=+$($tickSnap.uploadDelta) " +
                "period=$($tickSnap.tickPeriodMs)ms digest=$($tickSnap.digests)")
        }
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }
} finally {
    if (-not $KeepServer) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
    $ErrorActionPreference = $prevEap
}

$skipText = @()
if ($fullscreenSkipReason) { $skipText += "Fullscreen SKIP（$fullscreenSkipReason，未冒充通过）" }
if ($webglSkipReason) { $skipText += "WebGL2 SKIP（$webglSkipReason，未冒充通过）" }
if ($clipboardPermissionSkipReason) {
    $skipText += "剪贴板权限拒绝 SKIP（$clipboardPermissionSkipReason）"
}
$outcome = Get-WebSmokeOutcome -FailCount $fail -SkipCount $skipText.Count -AllowSkip ([bool]$AllowSkip)
if ($skipText.Count -gt 0) {
    try {
        $targetDir = Split-Path -Parent $skipLogPath
        if (-not (Test-Path -LiteralPath $targetDir)) {
            New-Item -ItemType Directory -Force -Path $targetDir -ErrorAction Stop | Out-Null
        }
        [System.IO.File]::WriteAllText(
            $skipLogPath,
            (($skipText -join "`n") + "`n"),
            [System.Text.UTF8Encoding]::new($false)
        )
    } catch {
        Write-Output "[web-smoke] FAIL: SKIP 标记写盘失败：$($_.Exception.Message)"
        exit 1
    }
}
$capabilities = @("渲染、HiDPI、ResizeObserver、剪贴板、真实 Ctrl+C/V、" +
    "Ctrl+Backspace/Delete 按词删除、点击输入、" +
    "焦点隔离、单/双指触摸 pointer、单行 IME、多行 TextArea IME 组字/换行/全选替换、" +
    "keyup/repeat、文件拖放、ARIA 镜像、ARIA 节点激活、" +
    "表单 required/invalid 与稳定 live region 标记、ARIA 容器/内容层拓扑恢复与委托 click 重装、" +
    "同 id IME 抢占拒绝、失败安装事务回滚、同实例重试、缓存节点恢复与焦点保留、" +
    "焦点代理、Tab 遍历、Tab 出口与 Alt+Left/Ctrl+PageUp 浏览器导航放行、" +
    "表格 / TreeView / ListView / Tabs / ComboBox / MenuBar / " +
    "ContextMenu / Dialog 键盘导航、多 canvas/runtime 隔离、非安全上下文剪贴板降级、" +
    "开发者统一调试快照 / 按需帧统计 / 语义树标签查询、Web Tick 心跳与 Spinner/Skeleton 动画")
if (-not $fullscreenSkipReason) { $capabilities += "Fullscreen API" }
  if (-not $webglSkipReason) { $capabilities += "可选 WebGL2 实例化场景与上下文恢复" }
  if (-not $webglSkipReason) { $capabilities += "WebGL2 多纹理批次与 2D 像素对拍" }
$capabilityText = $capabilities -join "、"
$nonReleaseText = @($skipText + $nonReleaseReasons) | Where-Object { $_ }
if ($outcome.ExitCode -eq 1) {
    Write-Output "[web-smoke] FAIL: $fail 项"
    exit 1
} elseif ($outcome.ExitCode -eq 2) {
    Write-Output "[web-smoke] INCOMPLETE: $capabilityText；$($skipText -join '；')"
    Write-Output "WEB SMOKE: INCOMPLETE（skips=$($skipText.Count)，见 $skipLogPath；发布前必须消除必要能力 SKIP）"
    exit 2
} elseif ($nonReleaseText.Count -gt 0) {
    Write-Output "[web-smoke] PASS (NON-RELEASE): $capabilityText；$($nonReleaseText -join '；')"
    Write-Output "WEB SMOKE: PASS (NON-RELEASE; skips=$($skipText.Count); nonrelease=$($nonReleaseReasons.Count); $skipLogPath)"
} else {
    Write-Output "[web-smoke] PASS: $capabilityText 都正确"
    Write-Output 'WEB SMOKE: PASS'
}
exit 0
