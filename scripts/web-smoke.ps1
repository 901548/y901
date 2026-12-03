<#
.SYNOPSIS
  Web（T3）冒烟：构建 wasm → 真浏览器渲染 → 断言绘制、DPI、元素尺寸与真实交互正确。

.DESCRIPTION
  这是 Web 端**第一个真正的端到端验证**。此前只有"wasm32 能编译"与"宿主机纯函数单测"，
  DOM / canvas / rAF 的行为从来没在浏览器里被检查过。

  二十一步，每步都在本脚本里，失败即 EXIT 1：
    1. `cargo build -p y901-shell --target wasm32-unknown-unknown --release` + `wasm-bindgen`；
    2. `python -m http.server` 起在 www/，Chrome `--headless=new --screenshot` 抓图，
       用 `target/pngstats.py` 统计非背景像素（< 1% 判为 BLANK）；
    3. 打开 `www/smoke.html`（CSS 固定 400×300），用 `--force-device-scale-factor=2`
       验证 `canvas.width == 400 × dpr` —— 这一条直接检验 HiDPI 代码路径；
       再把 CSS 改成 320×200，验证 `ResizeObserver` 把背存储更新到 640×400。
    4. 打开 `www/interaction.html`，通过 CDP 真实点击 TextInput、键入 `Z`、
       按 Backspace，再读取只读语义树确认焦点和文本缓冲区都按预期变化；
       同页发送 touchStart / touchMove / touchEnd，确认触摸指针同样进入 Host；
       再同步派发 48 个 pointermove，确认 DOM 层只把一个最新移动送入 Host。
    5. 点击页面外部 `<input>` 输入 `X`，确认 Y901 的文本不变；再点回 canvas 输入 `Y`，
       验证焦点隔离与恢复。
    6. 同页通过 CDP `Input.imeSetComposition` 输入拼音 `ni`，确认预编辑串进入控件；
       再提交 `你`，确认正文更新且预编辑串清空。
    7. 同页发送 ArrowDown 的真实按下、autoRepeat 与释放，确认 keydown / repeat / keyup
       都穿过框架事件层。
    8. 用 CDP 真实文件拖放 3 个文件，确认浏览器 File 元数据进入 Host，状态行可见。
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
    14. 打开 composites.html，验证 ComboBox 的 Enter 弹层、listbox / option、
       键盘选择与命令回写；再验证 MenuBar / menu / menuitem 的键盘打开、
       活动菜单项、命令回写与焦点恢复。
    15. 打开 overlays.html，验证 ContextMenu 的右键打开、方向键、Enter / Esc，
        以及 Dialog 的模态焦点陷阱、aria-modal、方向键切换按钮、Enter 提交、
        Esc 关闭和焦点恢复；每步核对隐藏 ARIA 镜像与 Chrome AXTree。
    16. 打开 fullscreen.html：无用户手势的 `set_fullscreen(true)` 必须被明确拒绝；
        再由真实按钮点击进入 canvas 全屏，读探针确认
        `document.fullscreenElement` 指向 canvas，最后退出并确认清空。
        无头环境 `fullscreenEnabled=false` 时明确 SKIP，不冒充通过。
    17. 启用 `webgl` feature 单独构建 `www/pkg-webgl`，打开 webgl.html：
        用 `y901_renderer_probe()` 确认 `renderer=webgl2` 且实例化场景就绪
        （自动回退 2D 或只走纹理上屏都不算通过）；验证首帧场景提交、无脏区帧
        GPU/上传计数不增长、输入后实例/批次/图集统计非零。截图与同页 2D 基线
        做单通道容差 2、显著差异 ≤3% 的有界比较。再用 `WEBGL_lose_context`
        真实丢失/恢复上下文，断言恢复事件、GPU 资源重建、恢复帧 full，
        并确认输入后重新进入实例化场景。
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
        开发诊断面，不作为业务稳定契约。
    21. 打开 ticks.html，验证 Web rAF 循环会按统一节拍广播 `UiEvent::Tick`：
        debug.ticks / frames / uploadedFrames 在 250ms 内持续增长，有订阅者时
        tickPeriodMs=16；Spinner 与 Skeleton 的 canvas 像素 FNV 摘要必须变化。

  动态尺寸验收不能再用 `--dump-dom`：该模式不推进 rAF / ResizeObserver。
  这里通过 Chrome 调试端口 + `scripts/web-cdp-probe.mjs`（Node 22+ 内置 WebSocket）
  按真实时间等页面跑完，再读取 `document.title`；不引 puppeteer / playwright / npm 包。

.EXAMPLE
  pwsh scripts/web-smoke.ps1
  pwsh scripts/web-smoke.ps1 -KeepServer   # 不自动关服务，方便手动开浏览器看
#>
[CmdletBinding()]
param(
    [switch]$KeepServer
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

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
    Write-Output '[web-smoke] SKIP: 没有 Chrome/Edge，端到端验证未执行（不是通过）'
    exit 0
}

# ---- wasm-bindgen CLI ----
$bindgen = $env:WASM_BINDGEN
if ([string]::IsNullOrWhiteSpace($bindgen) -or -not (Test-Path $bindgen)) {
    $bindgen = Get-ChildItem "$env:LOCALAPPDATA\.wasm-pack" -Recurse -Filter 'wasm-bindgen.exe' -ErrorAction SilentlyContinue |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $bindgen) {
    Write-Output '[web-smoke] SKIP: 没有 wasm-bindgen CLI（cargo install wasm-bindgen-cli --version 0.2.129）'
    exit 0
}

$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $node) {
    throw '需要 Node.js >= 22（动态 resize 验收使用内置 WebSocket）'
}

$prevEap = $ErrorActionPreference
$ErrorActionPreference = 'Continue'

Write-Output '==> cargo build -p y901-shell --release --target wasm32-unknown-unknown'
& cargo build -p y901-shell --release --target wasm32-unknown-unknown --offline 2>&1 | Select-Object -Last 3
$code = $LASTEXITCODE
if ($code -ne 0) { $ErrorActionPreference = $prevEap; throw "cargo build 失败（exit $code）" }

Write-Output '==> wasm-bindgen -> www/pkg'
& $bindgen 'target\wasm32-unknown-unknown\release\y901_shell.wasm' --target web --out-dir 'www\pkg' 2>&1 | Select-Object -Last 2
if ($LASTEXITCODE -ne 0) { $ErrorActionPreference = $prevEap; throw "wasm-bindgen 失败" }

Write-Output '==> cargo build -p y901-shell --features a11y --release --target wasm32-unknown-unknown'
& cargo build -p y901-shell --release --target wasm32-unknown-unknown --features a11y --offline 2>&1 | Select-Object -Last 3
$code = $LASTEXITCODE
if ($code -ne 0) { $ErrorActionPreference = $prevEap; throw "a11y cargo build 失败（exit $code）" }

Write-Output '==> wasm-bindgen -> www/pkg-a11y'
& $bindgen 'target\wasm32-unknown-unknown\release\y901_shell.wasm' --target web --out-dir 'www\pkg-a11y' 2>&1 | Select-Object -Last 2
if ($LASTEXITCODE -ne 0) { $ErrorActionPreference = $prevEap; throw "a11y wasm-bindgen 失败" }

Write-Output '==> cargo build -p y901-shell --features webgl --release --target wasm32-unknown-unknown'
& cargo build -p y901-shell --release --target wasm32-unknown-unknown --features webgl --offline 2>&1 | Select-Object -Last 3
$code = $LASTEXITCODE
if ($code -ne 0) { $ErrorActionPreference = $prevEap; throw "webgl cargo build 失败（exit $code）" }

Write-Output '==> wasm-bindgen -> www/pkg-webgl'
& $bindgen 'target\wasm32-unknown-unknown\release\y901_shell.wasm' --target web --out-dir 'www\pkg-webgl' 2>&1 | Select-Object -Last 2
if ($LASTEXITCODE -ne 0) { $ErrorActionPreference = $prevEap; throw "webgl wasm-bindgen 失败" }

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

function Invoke-CdpProbe {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$UrlFragment,
        [string]$Scale = '1',
        [string]$Mode = 'title',
        [int]$TimeoutMs = 15000,
        [switch]$NoDisableGpu,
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
        return $probeLine.Substring('CDP_RESULT='.Length) | ConvertFrom-Json
    } finally {
        Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
    }
}

$fail = 0
$webglSkipReason = ''
$fullscreenSkipReason = ''
$clipboardPermissionSkipReason = ''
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
        $probe = Invoke-CdpProbe -Name 'dpi' -Url $smokeUrl -UrlFragment 'smoke.html' -Scale '2'
        $dom = "<title>$([string]$probe.title)</title>"
    } catch {
        Write-Output "[web-smoke] FAIL: $($_.Exception.Message)"
        $fail++
    }

    if ($null -ne $dom) {
        $m = [regex]::Match($dom, 'SMOKE (?:OK|LATE) W=(\d+) H=(\d+) DPR=([\d.]+) CLIP=([^<\s]+) RW=(\d+) RH=(\d+) RESIZE=(OK|TIMEOUT)')
    }
    if ($null -eq $dom) {
        # 上面已经记录失败。
    } elseif (-not $m.Success) {
        $bad = [regex]::Match($dom, 'SMOKE FAIL ([^<]*)')
        $why = if ($bad.Success) { $bad.Groups[1].Value } else { '未找到 SMOKE 标记（wasm 未启动？）' }
        Write-Output "[web-smoke] FAIL: DPI / resize 检查拿不到尺寸 —— $why"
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
    Write-Output '==> interaction.html（真实点击 + 键盘输入 + Backspace + Ctrl+C/V）'
    $interactionUrl = "http://127.0.0.1:$port/interaction.html"
    try {
        $probe = Invoke-CdpProbe -Name 'interaction' -Url $interactionUrl `
            -UrlFragment 'interaction.html' -Scale '1' -Mode 'interaction'
        $focused = [bool]$probe.focused
        $initialValue = [string]$probe.initialValue
        $typedValue = [string]$probe.typedValue
        $restoredValue = [string]$probe.restoredValue
        $clipboardOut = [string]$probe.clipboardOut
        $externalPasted = [string]$probe.externalPasted
        $clipboardIn = [string]$probe.clipboardIn
        $metaClipboard = [string]$probe.metaClipboard
        $spaceLastCommand = [string]$probe.spaceLastCommand
        Write-Output ("[web-smoke] 交互实测 focused=$focused initial=$initialValue " +
            "typed=$typedValue restored=$restoredValue")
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
        } elseif ($clipboardOut -ne 'admin' -or $externalPasted -ne 'admin') {
            Write-Output ("[web-smoke] FAIL: Y901 Ctrl+C 未写入系统剪贴板" +
                "（缓存=$clipboardOut 外部粘贴=$externalPasted）")
            $fail++
        } elseif ($clipboardIn -ne 'EXTERNAL-901') {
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
        $altKeyDownDelta = [int]$probe.keyDownDelta
        $altGraphReported = [bool]$probe.altGraphReported
        Write-Output ("[web-smoke] AltGr 实测 initial='$altInitial' value='$altValue' " +
            "keyDownDelta=$altKeyDownDelta AltGraph=$altGraphReported")
        if ($altInitial -ne 'admin' -or $altValue -ne 'admin@') {
            Write-Output "[web-smoke] FAIL: AltGr 字符应只插入一次（admin -> admin@，实际 '$altValue'）"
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
        Write-Output ("[web-smoke] IME 实测 focused=$focused initial=$initialText " +
            "composing=$composingText preedit=$preedit committed=$committedText " +
            "repeat='$repeatedCommittedText'")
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
        $names = @($probe.files | ForEach-Object { [string]$_.name })
        $sizes = @($probe.files | ForEach-Object { [int64]$_.size })
        $status = [string]$probe.status
        Write-Output ("[web-smoke] 文件拖放 count=$dropCount " +
            "names=$($names -join ',') sizes=$($sizes -join ',')")
        Write-Output "[web-smoke] 状态行 = $status"
        if ($dropCount -lt 1) {
            Write-Output '[web-smoke] FAIL: Host 没有收到 FileDrop'
            $fail++
        } elseif (($names -join ',') -ne 'alpha.txt,beta.csv,gamma.bin') {
            Write-Output "[web-smoke] FAIL: 拖入文件名不对：$($names -join ',')"
            $fail++
        } elseif (($sizes -join ',') -ne '6,8,16') {
            Write-Output "[web-smoke] FAIL: 拖入文件大小不对：$($sizes -join ',')"
            $fail++
        } elseif ($status -notmatch 'alpha\.txt' -or $status -notmatch 'gamma\.bin') {
            Write-Output "[web-smoke] FAIL: 状态行没有显示拖入文件：$status"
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
        } elseif ($imeValue -ne '') {
            Write-Output "[web-smoke] FAIL: 焦点代理不应复制 Y901 文本到原生 value：'$imeValue'"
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
            $focusValue -ne '' -or $focusDescription -notmatch 'adminZ') {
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
                } elseif ([string]$step.imeValue -ne '') {
                    $tabProblem = "第 $($i + 1) 步焦点代理不应复制原生 value：'$([string]$step.imeValue)'"
                } elseif ($axName -ne $expectedLabels[$i] -or $axValue -ne '') {
                    $tabProblem = "第 $($i + 1) 步 AX 焦点应为 $($expectedLabels[$i])/''，实际 $axName/'$axValue'"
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
                "expanded=$([string]$step.priorityExpanded) " +
                "list=$([string]$step.listRole)/$([string]$step.listTargetLabel) " +
                "menubar=$([string]$step.menuBarTargetLabel) " +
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
                [string]$s0.imeLabel -ne '优先级' -or
                [string]$s0.imeDescription -notmatch [regex]::Escape('组合框；当前值：请选择')) {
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
                [int]$s4.listboxCount -ne 0 -or
                [int]$s4.optionCount -ne 0 -or
                [string]$s4.imeDescription -notmatch [regex]::Escape('当前值：高')) {
                $compositesProblem = "ComboBox Enter 提交后值/状态/焦点恢复不对"
            }
        }
        if (-not $compositesProblem) {
            $s5 = $steps[5]
            $f5 = @($s5.focusedIds | ForEach-Object { [string]$_ })
            if ($f5.Count -ne 1 -or $f5[0] -ne 'app-menu' -or
                [string]$s5.menuBarRole -ne 'menubar' -or
                [string]$s5.menuBarLabel -ne '应用菜单' -or
                [string]$s5.menuBarTargetId -ne 'y901-a11y-app-menu_u23_item0' -or
                [string]$s5.menuBarTargetRole -ne 'menuitem' -or
                [string]$s5.menuBarTargetLabel -ne '文件' -or
                [string]$s5.imeDescription -notmatch [regex]::Escape('当前菜单项：文件') -or
                [string]$s5.axMenuBarTarget -ne 'y901-a11y-app-menu_u23_item0') {
                $compositesProblem = "Tab 聚焦 MenuBar 后的 menubar/menuitem 活动项不对"
            }
        }
        if (-not $compositesProblem) {
            $s6 = $steps[6]
            if ([string]$s6.menuBarTargetId -ne 'y901-a11y-app-menu_u23_item1' -or
                [string]$s6.menuBarTargetLabel -ne '编辑' -or
                [string]$s6.menuBarTargetRole -ne 'menuitem' -or
                [string]$s6.imeDescription -notmatch [regex]::Escape('当前菜单项：编辑')) {
                $compositesProblem = "MenuBar → 未移动到「编辑」"
            }
        }
        if (-not $compositesProblem) {
            $s7 = $steps[7]
            $f7 = @($s7.focusedIds | ForEach-Object { [string]$_ })
            if ($f7.Count -ne 1 -or $f7[0] -ne 'app-menu.menu1' -or
                [string]$s7.menuPopupRole -ne 'menu' -or
                [string]$s7.menuPopupLabel -ne '编辑' -or
                [string]$s7.menuTargetId -ne 'y901-a11y-app-menu_u2e_menu1_u23_item0' -or
                [string]$s7.menuTargetRole -ne 'menuitem' -or
                [string]$s7.menuTargetLabel -ne '撤销' -or
                [string]$s7.imeLabel -ne '编辑' -or
                [string]$s7.imeDescription -notmatch [regex]::Escape('当前菜单项：撤销') -or
                [string]$s7.axMenuTarget -ne 'y901-a11y-app-menu_u2e_menu1_u23_item0') {
                $compositesProblem = "Enter 打开 Menu 后的 menu/menuitem 活动项不对"
            }
        }
        if (-not $compositesProblem) {
            $s8 = $steps[8]
            if ([string]$s8.menuTargetId -ne 'y901-a11y-app-menu_u2e_menu1_u23_item1' -or
                [string]$s8.menuTargetLabel -ne '重做' -or
                [string]$s8.imeDescription -notmatch [regex]::Escape('当前菜单项：重做') -or
                [string]$s8.axMenuTarget -ne 'y901-a11y-app-menu_u2e_menu1_u23_item1') {
                $compositesProblem = "Menu ↓ 未移动到「重做」"
            }
        }
        if (-not $compositesProblem) {
            $s9 = $steps[9]
            $f9 = @($s9.focusedIds | ForEach-Object { [string]$_ })
            if ($f9.Count -ne 1 -or $f9[0] -ne 'app-menu' -or
                [int]$s9.menuCount -ne 0 -or
                [string]$s9.menuBarTargetLabel -ne '编辑' -or
                [string]$s9.menuStatus -ne '菜单：编辑 / 重做' -or
                [string]$s9.priorityValue -ne '高' -or
                [string]$s9.imeDescription -notmatch [regex]::Escape('当前菜单项：编辑')) {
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
            if ([string]$s2.menuRole -ne '' -or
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
                [string]$s3.menuTargetLabel -ne '复制') {
                $overlaysProblem = "再次右键没有重新聚焦菜单第一项"
            }
        }
        if (-not $overlaysProblem) {
            $s4 = $steps[4]
            $f4 = @($s4.focusedIds | ForEach-Object { [string]$_ })
            if ([string]$s4.menuRole -ne '' -or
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
            $gpuDrawn -le 0 -or $gpuBatches -le 0 -or $gpuAtlasBytes -le 0) {
            Write-Output ("[web-smoke] FAIL: GPU 场景提交统计不完整：" +
                "frames=$gpuFrames instances=$gpuInstances drawn=$gpuDrawn " +
                "batches=$gpuBatches atlasBytes=$gpuAtlasBytes")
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
            Write-Output ("[web-smoke] WebGL2 实测 renderer=$renderer dpr=$($probe.dpr) " +
                "canvas=$($probe.canvasWidth)x$($probe.canvasHeight) " +
                "first=$firstPlan idleSkip=+$($probe.idleSkippedDelta) " +
                "gpuFrames=$gpuFrames instances=$gpuInstances drawn=$gpuDrawn " +
                "batches=$gpuBatches atlasBytes=$gpuAtlasBytes input=$lastUpload " +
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

        if ($batchRenderer -ne 'webgl2') {
            Write-Output "[web-smoke] FAIL: 多纹理批次页渲染器不是 webgl2：$batchRenderer"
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
            Write-Output ("[web-smoke] 多纹理批次实测 renderer=$batchRenderer " +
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
        } elseif ([string]$insecure.roundTrip.clipboardOut -ne 'admin' -or
            [string]$insecure.roundTrip.externalPasted -ne 'admin' -or
            [string]$insecure.roundTrip.clipboardIn -ne 'EXTERNAL-INSECURE-901') {
            $insecureProblem = "非安全上下文双向回环失败：$($insecure.roundTrip | ConvertTo-Json -Compress)"
        }
        if ($insecureProblem) {
            Write-Output "[web-smoke] FAIL: $insecureProblem"
            $fail++
        } else {
            Write-Output ("[web-smoke] 非安全上下文实测 secure=false clipboard=缺失 " +
                "execCommand=可用 forced-cache=admin roundtrip=admin/EXTERNAL-INSECURE-901")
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
            } elseif ([string]$denied.roundTrip.clipboardOut -ne 'admin' -or
                [string]$denied.roundTrip.externalPasted -ne 'admin' -or
                [string]$denied.roundTrip.clipboardIn -ne 'EXTERNAL-DENIED-901') {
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
                    "unhandled=0 roundtrip=admin/EXTERNAL-DENIED-901")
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
            -UrlFragment 'debug.html' -Scale '1' -Mode 'debug' -TimeoutMs 20000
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
        } elseif (-not ($debugSnap.totalFrameUs -is [double] -or $debugSnap.totalFrameUs -is [int] -or
            $debugSnap.totalFrameUs -is [long])) {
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
                "trace-cap=$($debugSnap.traceCapacity) trace-evict=OK trace-clear=OK")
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

if ($fail -gt 0) { Write-Output "[web-smoke] FAIL: $fail 项"; exit 1 }
$skipText = @()
if ($fullscreenSkipReason) { $skipText += "Fullscreen SKIP（$fullscreenSkipReason，未冒充通过）" }
if ($webglSkipReason) { $skipText += "WebGL2 SKIP（$webglSkipReason，未冒充通过）" }
if ($clipboardPermissionSkipReason) {
    $skipText += "剪贴板权限拒绝 SKIP（$clipboardPermissionSkipReason）"
}
$capabilities = @("渲染、HiDPI、ResizeObserver、剪贴板、真实 Ctrl+C/V、点击输入、" +
    "焦点隔离、单/双指触摸 pointer、IME、keyup/repeat、文件拖放、ARIA 镜像、ARIA 节点激活、" +
    "焦点代理、Tab 遍历、表格 / TreeView / ListView / Tabs / ComboBox / MenuBar / " +
    "ContextMenu / Dialog 键盘导航、多 canvas/runtime 隔离、非安全上下文剪贴板降级、" +
    "开发者统一调试快照 / 按需帧统计 / 语义树标签查询、Web Tick 心跳与 Spinner/Skeleton 动画")
if (-not $fullscreenSkipReason) { $capabilities += "Fullscreen API" }
  if (-not $webglSkipReason) { $capabilities += "可选 WebGL2 实例化场景与上下文恢复" }
  if (-not $webglSkipReason) { $capabilities += "WebGL2 多纹理批次与 2D 像素对拍" }
$capabilityText = $capabilities -join "、"
if ($skipText.Count -gt 0) {
    Write-Output "[web-smoke] PASS: $capabilityText；$($skipText -join '；')"
} else {
    Write-Output "[web-smoke] PASS: $capabilityText 都正确"
}
exit 0
