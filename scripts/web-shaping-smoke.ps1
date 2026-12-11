<#
.SYNOPSIS
  Web Text 2.0 shaping fixture 的端到端验收：字体回退 + 混合文本折行。

.DESCRIPTION
  该脚本只验收 `www/shaped.html`，不构建 wasm、不修改 `www/pkg-shaping`：
    1. 检查 pkg-shaping、字体和 OFL 素材是否存在且非空；
    2. 用 Python 在 `www/` 启动本地静态服务器；
    3. 用 Chrome/Edge headless + CDP 打开 shaped.html；
    4. 等待页面探针完成，断言主字体、三套回退字体、混合文本宽度和窄宽行数。

  `-FontErrorRegression` 额外打开 `?font_error_regression=1`：先灌入不可解析的
  4 字节坏回退，要求它被前置校验拒绝；随后仍加载主字体和三套合法回退并渲染。
  该模式只允许一条包含“回退字体解析失败”的预期 console.error。

  `-FallbackFirstRegression` 打开 `?font_load_stats=1`：用现有 19.7 MB 主字体和
  三套合法回退，断言至少一个回退在主字体前请求/安装、其余回退在其后到达，
  且主字体最终生效、3/3 回退加载、无 console.error。脚本同时记录每个字体请求
  的字节数、performance.now 起止时间、runtime 帧/上屏计数；performance.memory
  只在浏览器实际支持时记录，不用于通过/失败阈值。

  `-ColorEmojiPixelRegression` 打开 `?color_emoji=1`：额外加载 Debian
  NotoColorEmoji（CBDT/CBLC）到临时静态目录（不写入 www/ 或仓库大文件），
  先用浏览器 FontFace + Canvas 2D 建立彩色像素参考，再让 Y901 runtime 使用同一
  字体绘制彩色 emoji。只有真实 canvas 出现多色像素才算 PASS；仅有 cmap coverage
  或 advance 时报告 COLOR_EMOJI=UNSUPPORTED，不会伪报通过。

  `www/pkg-shaping` 必须由 shaping feature 预先构建。若目录不存在或缺少 API，
  本脚本会直接给出错误，不会回退到旧 pkg，也不会把“未执行”当成通过。

.EXAMPLE
  pwsh scripts/web-shaping-smoke.ps1
  pwsh scripts/web-shaping-smoke.ps1 -KeepServer
  pwsh scripts/web-shaping-smoke.ps1 -FontErrorRegression
  pwsh scripts/web-shaping-smoke.ps1 -FallbackFirstRegression
  pwsh scripts/web-shaping-smoke.ps1 -ColorEmojiPixelRegression
  pwsh scripts/web-shaping-smoke.ps1 -TimeoutMs 120000
#>
[CmdletBinding()]
param(
    [switch]$KeepServer,
    [switch]$FontErrorRegression,
    [switch]$FallbackFirstRegression,
    [switch]$ColorEmojiPixelRegression,
    [string]$ColorEmojiFont = '',
    [int]$TimeoutMs = 90000
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$utf8 = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = $utf8
$OutputEncoding = $utf8
$env:PYTHONUTF8 = '1'
$env:PYTHONIOENCODING = 'utf-8'

function Test-NonEmptyFile {
    param([Parameter(Mandatory)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return $false
    }
    return ((Get-Item -LiteralPath $Path).Length -gt 0)
}

function Write-Fail {
    param([Parameter(Mandatory)][string]$Message)
    Write-Output "[web-shaping-smoke] FAIL: $Message"
}

function Format-SmokeNumber {
    param(
        [double]$Value,
        [string]$Format = '0.###'
    )
    return $Value.ToString($Format, [Globalization.CultureInfo]::InvariantCulture)
}

$regressionModeCount = 0
if ($FontErrorRegression) { $regressionModeCount += 1 }
if ($FallbackFirstRegression) { $regressionModeCount += 1 }
if ($ColorEmojiPixelRegression) { $regressionModeCount += 1 }
if ($regressionModeCount -gt 1) {
    Write-Fail '字体回归模式一次只能选择一个：-FontErrorRegression / -FallbackFirstRegression / -ColorEmojiPixelRegression'
    exit 1
}

$pkgDir = Join-Path $root 'www/pkg-shaping'
$pkgJs = Join-Path $pkgDir 'y901_shell.js'
$pkgWasm = Join-Path $pkgDir 'y901_shell_bg.wasm'
if (-not (Test-NonEmptyFile -Path $pkgJs) -or
    -not (Test-NonEmptyFile -Path $pkgWasm)) {
    Write-Fail (
        'pkg-shaping 尚未构建或缺少 www/pkg-shaping/y901_shell.js / ' +
        'y901_shell_bg.wasm。请先运行 scripts/web-build.ps1 -Profile release -Shaping -DevTools；' +
        '本脚本不会回退到旧 pkg。'
    )
    exit 1
}

$requiredAssets = @(
    [pscustomobject]@{ Label = 'shaped.html'; Path = (Join-Path $root 'www/shaped.html') },
    [pscustomobject]@{ Label = 'default.ttf'; Path = (Join-Path $root 'www/fonts/default.ttf') },
    [pscustomobject]@{
        Label = 'NotoSansArabic-Regular.ttf'
        Path = (Join-Path $root 'www/fonts/NotoSansArabic-Regular.ttf')
    },
    [pscustomobject]@{
        Label = 'NotoSansHebrew-Regular.ttf'
        Path = (Join-Path $root 'www/fonts/NotoSansHebrew-Regular.ttf')
    },
    [pscustomobject]@{
        Label = 'NotoSansDevanagari-Regular.ttf'
        Path = (Join-Path $root 'www/fonts/NotoSansDevanagari-Regular.ttf')
    },
    [pscustomobject]@{ Label = 'OFL.txt'; Path = (Join-Path $root 'www/fonts/OFL.txt') }
)
$missingAssets = @(
    $requiredAssets |
        Where-Object { -not (Test-NonEmptyFile -Path $_.Path) } |
        ForEach-Object { $_.Label }
)
if ($missingAssets.Count -gt 0) {
    Write-Fail "shaping 验收素材缺失或为空：$($missingAssets -join '、')"
    exit 1
}

$colorEmojiFontPath = $null
if ($ColorEmojiPixelRegression) {
    if ([string]::IsNullOrWhiteSpace($ColorEmojiFont)) {
        $ColorEmojiFont = $env:Y901_COLOR_EMOJI_FONT
    }
    if ([string]::IsNullOrWhiteSpace($ColorEmojiFont)) {
        $ColorEmojiFont = Join-Path $root (
            'target\agent-web-color\color-font\deb-extract\' +
            'usr\share\fonts\truetype\noto\NotoColorEmoji.ttf'
        )
    }
    $colorEmojiFontPath = [IO.Path]::GetFullPath($ColorEmojiFont)
    if (-not (Test-NonEmptyFile -Path $colorEmojiFontPath)) {
        Write-Fail (
            "彩色 emoji 回归字体不存在或为空：$colorEmojiFontPath。" +
            '请通过 -ColorEmojiFont 或 $env:Y901_COLOR_EMOJI_FONT 指定 CBDT/CBLC ' +
            'NotoColorEmoji.ttf；字体不得放入仓库 www/。'
        )
        exit 1
    }
}

$pkgJsText = Get-Content -LiteralPath $pkgJs -Raw
$requiredExports = @(
    'y901_start',
    'y901_font_loaded_for',
    'y901_font_fallback_loaded',
    'y901_font_fallback_loaded_for',
    'y901_tree_probe_for',
    'y901_tree_action_for',
    'y901_renderer_probe_for'
)
$missingExports = @(
    $requiredExports |
        Where-Object { $pkgJsText -notmatch ('\b' + [regex]::Escape($_) + '\b') }
)
if ($missingExports.Count -gt 0) {
    Write-Fail (
        "pkg-shaping 缺少 shaping/devtools API 导出：$($missingExports -join '、')。" +
        '请运行 scripts/web-build.ps1 -Profile release -Shaping -DevTools 重新构建。'
    )
    exit 1
}

$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $node) {
    Write-Fail '需要 Node.js >= 22（CDP 探针使用内置 WebSocket）'
    exit 1
}
& $node -e "if (typeof WebSocket === 'undefined') process.exit(3)" | Out-Null
if ($LASTEXITCODE -ne 0) {
    Write-Fail '当前 Node 没有全局 WebSocket；请升级到 Node.js >= 22'
    exit 1
}

$python = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $python) {
    Write-Fail '需要 python 启动本地静态服务器'
    exit 1
}

$chromeCandidates = @(
    $env:Y901_CHROME_PATH,
    "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
    "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe",
    "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
)
$chrome = $chromeCandidates |
    Where-Object {
        -not [string]::IsNullOrWhiteSpace($_) -and
        (Test-Path -LiteralPath $_ -PathType Leaf)
    } |
    Select-Object -First 1
if (-not $chrome) {
    Write-Fail '没有找到 Chrome 或 Edge；无法执行浏览器验收'
    exit 1
}

$listener = [System.Net.Sockets.TcpListener]::new(
    [System.Net.IPAddress]::Loopback,
    0
)
$listener.Start()
try {
    $port = ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
} finally {
    $listener.Stop()
}
$queryParts = @()
if ($FontErrorRegression) { $queryParts += 'font_error_regression=1' }
if ($FallbackFirstRegression) { $queryParts += 'font_load_stats=1' }
if ($ColorEmojiPixelRegression) { $queryParts += 'color_emoji=1' }
$pageQuery = if ($queryParts.Count -gt 0) { '?' + ($queryParts -join '&') } else { '' }
$pageUrl = "http://127.0.0.1:$port/shaped.html$pageQuery"
$server = $null
$chromeProc = $null
$profilePath = $null
$temporaryServeRoot = $null
$serveRoot = Join-Path $root 'www'
$workspaceTargetRoot = [IO.Path]::GetFullPath((Join-Path $root 'target'))
$workspaceTargetPrefix = $workspaceTargetRoot.TrimEnd(
    [IO.Path]::DirectorySeparatorChar
) + [IO.Path]::DirectorySeparatorChar
$failure = ''

try {
    if ($ColorEmojiPixelRegression) {
        $temporaryServeRoot = [IO.Path]::GetFullPath(
            (Join-Path $workspaceTargetRoot (
                'web-color-emoji-serve-' + [guid]::NewGuid().ToString('N')
            ))
        )
        if (-not $temporaryServeRoot.StartsWith(
            $workspaceTargetPrefix,
            [StringComparison]::OrdinalIgnoreCase
        )) {
            throw "拒绝在 target 之外创建彩色 emoji 临时目录：$temporaryServeRoot"
        }
        New-Item -ItemType Directory -Path $temporaryServeRoot -Force | Out-Null
        Copy-Item -LiteralPath (Join-Path $root 'www/shaped.html') `
            -Destination (Join-Path $temporaryServeRoot 'shaped.html')
        New-Item -ItemType Junction `
            -Path (Join-Path $temporaryServeRoot 'pkg-shaping') `
            -Target (Join-Path $root 'www/pkg-shaping') | Out-Null
        New-Item -ItemType Junction `
            -Path (Join-Path $temporaryServeRoot 'fonts') `
            -Target (Join-Path $root 'www/fonts') | Out-Null
        $testFonts = Join-Path $temporaryServeRoot 'test-fonts'
        New-Item -ItemType Directory -Path $testFonts -Force | Out-Null
        Copy-Item -LiteralPath $colorEmojiFontPath `
            -Destination (Join-Path $testFonts 'NotoColorEmoji.ttf')
        $serveRoot = $temporaryServeRoot
    }

    $server = Start-Process -FilePath $python `
        -ArgumentList @('-m', 'http.server', "$port", '--bind', '127.0.0.1') `
        -WorkingDirectory $serveRoot `
        -PassThru -WindowStyle Hidden

    $serverReady = $false
    $serverDeadline = [DateTime]::UtcNow.AddSeconds(15)
    while ([DateTime]::UtcNow -lt $serverDeadline) {
        if ($server.HasExited) {
            throw "本地静态服务器提前退出（exit $($server.ExitCode)）"
        }
        try {
            $response = Invoke-WebRequest -Uri $pageUrl -UseBasicParsing -TimeoutSec 1
            if ([int]$response.StatusCode -eq 200) {
                $serverReady = $true
                break
            }
        } catch {
            # Python 可能还在绑定端口，继续轮询。
        }
        Start-Sleep -Milliseconds 100
    }
    if (-not $serverReady) {
        throw "本地静态服务器未就绪：$pageUrl"
    }

    $targetRoot = [IO.Path]::GetFullPath((Join-Path $root 'target'))
    $profilePath = [IO.Path]::GetFullPath(
        (Join-Path $targetRoot ('chrome-prof-shaping-' + [guid]::NewGuid().ToString('N')))
    )
    $targetPrefix = $targetRoot.TrimEnd([IO.Path]::DirectorySeparatorChar) +
        [IO.Path]::DirectorySeparatorChar
    if (-not $profilePath.StartsWith($targetPrefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "拒绝在 target 之外创建 Chrome profile：$profilePath"
    }

    $chromeArgs = @(
        '--headless=new',
        '--disable-gpu',
        '--no-sandbox',
        '--no-first-run',
        '--no-default-browser-check',
        '--hide-scrollbars',
        '--window-size=1200,900',
        '--force-device-scale-factor=1',
        '--remote-debugging-port=0',
        '--remote-allow-origins=*',
        "--user-data-dir=$profilePath",
        $pageUrl
    )
    $chromeProc = Start-Process -FilePath $chrome `
        -ArgumentList $chromeArgs -PassThru -WindowStyle Hidden

    $devtoolsFile = Join-Path $profilePath 'DevToolsActivePort'
    $debugPort = 0
    for ($i = 0; $i -lt 150; $i++) {
        if ($chromeProc.HasExited) {
            throw "Chrome/Edge 提前退出（exit $($chromeProc.ExitCode)）"
        }
        if (Test-Path -LiteralPath $devtoolsFile) {
            $first = Get-Content -LiteralPath $devtoolsFile -TotalCount 1 `
                -ErrorAction SilentlyContinue
            if ($first -and [int]::TryParse([string]$first, [ref]$debugPort)) {
                break
            }
        }
        Start-Sleep -Milliseconds 100
    }
    if ($debugPort -le 0) {
        throw 'Chrome 调试端口未就绪'
    }

    $probeEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $probeRaw = & $node 'scripts\web-cdp-probe.mjs' `
            "$debugPort" 'shaped.html' "$TimeoutMs" 'title' 2>&1
        $probeExit = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $probeEap
    }
    $probeText = (@($probeRaw) | Out-String).Trim()
    if ($probeExit -ne 0) {
        throw "CDP 探针失败（exit $probeExit）：$probeText"
    }
    $probeLine = @(
        $probeRaw |
            Where-Object { ([string]$_).StartsWith('CDP_RESULT=') } |
            Select-Object -Last 1
    )
    if ($probeLine.Count -eq 0) {
        throw "CDP 探针没有返回 CDP_RESULT：$probeText"
    }
    $probeJson = ([string]$probeLine[0]).Substring('CDP_RESULT='.Length)
    $probeResult = $probeJson | ConvertFrom-Json -ErrorAction Stop
    if ([bool]$probeResult.timedOut) {
        throw "等待 shaped.html 探针完成超时；最后 title=$([string]$probeResult.title)"
    }

    $title = [string]$probeResult.title
    $jsonStart = $title.IndexOf('{')
    if ($jsonStart -lt 0) {
        throw "页面没有返回可解析的探针摘要：title=$title"
    }
    $summaryText = $title.Substring($jsonStart)
    try {
        $summary = $summaryText | ConvertFrom-Json -ErrorAction Stop
    } catch {
        throw "探针摘要 JSON 无效：$summaryText"
    }

    $consoleMessages = @()
    if ($null -ne $summary.consoleErrorMessages) {
        $consoleMessages = @(
            $summary.consoleErrorMessages | ForEach-Object { [string]$_ }
        )
    }
    $unexpectedConsoleMessages = @(
        $consoleMessages | Where-Object { $_ -notmatch '回退字体解析失败' }
    )
    $fontStats = $null
    $statsEntries = @()
    $statsMemoryLabel = ''

    $problems = @()
    if ($title -notlike 'SMOKE OK*') {
        $why = if ($summary.error) { [string]$summary.error } else { $title }
        $problems += "页面没有报告 SMOKE OK：$why"
    }
    if ([bool]$summary.ok -ne $true) {
        $problems += "summary.ok=$([string]$summary.ok)"
    }
    if ([bool]$summary.ready -ne $true) {
        $problems += "summary.ready=$([string]$summary.ready)"
    }
    if ([bool]$summary.pkgLoaded -ne $true) {
        $problems += 'pkg-shaping 没有加载'
    }
    if ([bool]$summary.runtimeStarted -ne $true) {
        $problems += 'runtime 没有启动'
    }
    if ([string]$summary.runtimeId -ne 'default') {
        $problems += "runtimeId=$([string]$summary.runtimeId)"
    }
    if ([bool]$summary.primaryLoaded -ne $true) {
        $problems += '主字体没有加载'
    }
    $fallbackLoaded = [int]$summary.fallbackLoaded
    $fallbackTotal = [int]$summary.fallbackTotal
    if ($fallbackTotal -ne 3 -or
        $fallbackLoaded -ne 3 -or
        $fallbackLoaded -ne $fallbackTotal) {
        $problems += "回退字体=$fallbackLoaded/$fallbackTotal（要求 3/3）"
    }
    if ([int]$summary.fontErrors -ne 0) {
        $problems += "fontErrors=$([int]$summary.fontErrors)"
    }
    if ($FallbackFirstRegression) {
        if ([bool]$summary.fontLoadStatsEnabled -ne $true) {
            $problems += 'fontLoadStatsEnabled 不为 true'
        }
        $fontStats = $summary.fontLoadStats
        if ($null -eq $fontStats) {
            $problems += '缺少 fontLoadStats 探针'
        } else {
            if ($null -ne $fontStats.entries) {
                $statsEntries = @($fontStats.entries)
            }
            $order = $fontStats.order
            if ($null -eq $order) {
                $problems += '缺少字体到达顺序统计'
            } else {
                if ([int]$order.fallbackBeforePrimary -lt 1) {
                    $problems += (
                        "主字体前到达的回退数=$([int]$order.fallbackBeforePrimary)" +
                        '（要求 >=1）'
                    )
                }
                if ([int]$order.fallbackAfterPrimary -lt 2) {
                    $problems += (
                        "主字体后到达的回退数=$([int]$order.fallbackAfterPrimary)" +
                        '（要求 >=2）'
                    )
                }
                if ([int]$order.primaryEntries -ne 1) {
                    $problems += "主字体请求数=$([int]$order.primaryEntries)（要求 1）"
                }
                if ([bool]$order.fallbackFirstThenPrimary -ne $true) {
                    $problems += '没有证据表明首个回退在主字体请求前完成安装'
                }
            }

            $expectedEntries = $fallbackTotal + 1
            if ($statsEntries.Count -ne $expectedEntries) {
                $problems += (
                    "字体统计条目=$($statsEntries.Count)（要求 $expectedEntries）"
                )
            }
            if ([bool]$fontStats.runtimeCountersSupported -ne $true) {
                $problems += '并非每个字体请求都取得了 runtime 帧/上屏计数'
            }
            if ([int]$fontStats.completedEntries -ne $statsEntries.Count) {
                $problems += (
                    "completedEntries=$([int]$fontStats.completedEntries) " +
                    "与条目数=$($statsEntries.Count) 不一致"
                )
            }

            $sumBytes = [long](($statsEntries | Measure-Object -Property bytes -Sum).Sum)
            if ([long]$fontStats.totalBytes -ne $sumBytes) {
                $problems += (
                    "totalBytes=$([long]$fontStats.totalBytes) 与逐项合计=" +
                    "$sumBytes 不一致"
                )
            }
            if ($sumBytes -le 0) {
                $problems += '字体统计字节合计为 0'
            }

            foreach ($entry in $statsEntries) {
                $requestStart = $entry.requestStartedAtMs
                $requestEnd = $entry.requestEndedAtMs
                if ($null -eq $requestStart -or $null -eq $requestEnd) {
                    $problems += "字体 $([string]$entry.id) 缺少请求起止时间"
                } elseif ([double]$requestEnd -lt [double]$requestStart) {
                    $problems += "字体 $([string]$entry.id) 请求结束早于开始"
                }
                if ($null -eq $entry.installStartedAtMs -or
                    $null -eq $entry.installEndedAtMs) {
                    $problems += "字体 $([string]$entry.id) 缺少安装起止时间"
                }
                if ([long]$entry.bytes -le 0) {
                    $problems += "字体 $([string]$entry.id) 字节数无效"
                }
                if ([bool]$entry.runtimeStart.supported -ne $true -or
                    [bool]$entry.runtimeAfterSettle.supported -ne $true) {
                    $problems += "字体 $([string]$entry.id) 缺少可用 runtime 计数"
                }
                if ($null -eq $entry.memoryStart -or
                    $null -eq $entry.memoryStart.supported) {
                    $problems += "字体 $([string]$entry.id) 缺少 memory 支持状态"
                }
            }

            $primaryEntry = @(
                $statsEntries | Where-Object { $_.kind -eq 'primary' }
            )
            $beforeEntries = @(
                $statsEntries | Where-Object {
                    $_.kind -eq 'fallback' -and
                    $_.relativeToPrimary -eq 'before_primary'
                }
            )
            if ($primaryEntry.Count -eq 1 -and $beforeEntries.Count -gt 0) {
                if ([double]$beforeEntries[0].installEndedAtMs -gt
                    [double]$primaryEntry[0].requestStartedAtMs) {
                    $problems += '首个回退安装结束晚于主字体请求开始'
                }
            }

            $memory = $fontStats.memoryAtEnd
            if ($null -eq $memory -or $null -eq $memory.supported) {
                $problems += '缺少 performance.memory 支持状态'
            } elseif ([bool]$memory.supported -eq $true) {
                $statsMemoryLabel = (
                    "supported used=$([long]$memory.usedJSHeapSize)B " +
                    "total=$([long]$memory.totalJSHeapSize)B " +
                    "limit=$([long]$memory.jsHeapSizeLimit)B"
                )
            } else {
                $statsMemoryLabel = "unsupported reason=$([string]$memory.reason)"
            }
        }
    }
    if ($FontErrorRegression) {
        if ([bool]$summary.fontErrorRegression -ne $true) {
            $problems += "fontErrorRegression=$([string]$summary.fontErrorRegression)"
        }
        if ([bool]$summary.invalidFallbackRejected -ne $true) {
            $problems += (
                "坏回退未被拒绝（rejected=$([string]$summary.invalidFallbackRejected), " +
                "error=$([string]$summary.invalidFallbackError)）"
            )
        }
        $invalidFallbackError = [string]$summary.invalidFallbackError
        if ($invalidFallbackError -notmatch '回退字体解析失败') {
            $problems += "坏回退错误不含预期文案：$invalidFallbackError"
        }
        if ([int]$summary.consoleErrors -ne $consoleMessages.Count) {
            $problems += (
                "consoleErrors=$([int]$summary.consoleErrors) 与消息数=" +
                "$($consoleMessages.Count) 不一致"
            )
        }
        if ($consoleMessages.Count -ne 1) {
            $problems += "预期坏回退 console.error 恰好 1 条，实际 $($consoleMessages.Count)"
        }
        if ($unexpectedConsoleMessages.Count -gt 0) {
            $problems += "存在非预期 console.error：$($unexpectedConsoleMessages -join ' | ')"
        }
    } elseif ([int]$summary.consoleErrors -ne 0) {
        $problems += "consoleErrors=$([int]$summary.consoleErrors)"
    }
    $colorEmoji = $null
    if ($ColorEmojiPixelRegression) {
        if ([bool]$summary.colorEmojiEnabled -ne $true) {
            $problems += "colorEmojiEnabled=$([string]$summary.colorEmojiEnabled)"
        }
        $colorEmoji = $summary.colorEmoji
        if ($null -eq $colorEmoji) {
            $problems += '缺少彩色 emoji 像素探针'
        } else {
            if ([long]$colorEmoji.bytes -le 0) {
                $problems += '彩色 emoji 字体字节数为 0'
            }
            $colorTables = @(
                $colorEmoji.tableTags | ForEach-Object { [string]$_ }
            )
            if ($colorTables -notcontains 'CBDT' -or
                $colorTables -notcontains 'CBLC') {
                $problems += (
                    "彩色 emoji 字体不是 CBDT/CBLC：tables=$($colorTables -join ',')"
                )
            }
            if ([bool]$colorEmoji.installed -ne $true) {
                $problems += (
                    "彩色 emoji 回退字体未安装：$([string]$colorEmoji.installError)"
                )
            }
            if ([bool]$colorEmoji.textApplied -ne $true) {
                $problems += '彩色 emoji 测试文本 set_text 未生效'
            }

            $reference = $colorEmoji.reference
            $referenceColorPixels = 0
            if ($null -eq $reference) {
                $problems += '缺少浏览器 FontFace 参考渲染结果'
            } else {
                $referenceColorPixels = [int]$reference.colorPixels
                if ([string]$reference.fontFaceStatus -ne 'loaded' -or
                    [bool]$reference.loaded -ne $true) {
                    $problems += (
                        "REFERENCE_FONT_UNSUPPORTED status=" +
                        "$([string]$reference.fontFaceStatus)"
                    )
                }
                if ([bool]$reference.coverage -ne $true) {
                    $problems += 'REFERENCE_FONT_UNSUPPORTED coverage=false'
                }
                if ($referenceColorPixels -le 0) {
                    $problems += (
                        'REFERENCE_FONT_UNSUPPORTED Canvas 2D 未产生彩色像素' +
                        "（ink=$([int]$reference.ink), " +
                        "advance=$([double]$reference.advancePx)）"
                    )
                }
                if ([int]$reference.categoryCount -lt 2) {
                    $problems += (
                        'REFERENCE_FONT_UNSUPPORTED 彩色类别数=' +
                        "$([int]$reference.categoryCount)（要求 >=2）"
                    )
                }
            }

            $y901Pixels = $colorEmoji.y901
            if ($null -eq $y901Pixels) {
                $problems += '缺少 Y901 彩色像素结果'
            } else {
                $y901ColorPixels = [int]$y901Pixels.colorPixels
                $y901NewColorPixels = [int]$y901Pixels.newColorPixels
                $y901CategoryCount = [int]$y901Pixels.newCategoryCount
                if ([double]$y901Pixels.emojiAdvanceDeltaPx -le 0) {
                    $problems += (
                        'Y901 emoji advance 对照无效：' +
                        "delta=$([double]$y901Pixels.emojiAdvanceDeltaPx), " +
                        "baselineMarkerX=$([double]$y901Pixels.baselineMarkerMinX), " +
                        "markerX=$([double]$y901Pixels.markerMinX)"
                    )
                }
                if ([int]$colorEmoji.missingGlyphErrors -gt 0) {
                    $problems += (
                        "Y901 报告 missing glyph=$([int]$colorEmoji.missingGlyphErrors) 条"
                    )
                }
                if ($y901NewColorPixels -le 0 -or $y901CategoryCount -lt 2) {
                    $problems += (
                        "COLOR_EMOJI=UNSUPPORTED " +
                        "referenceColorPixels=$referenceColorPixels " +
                        "referenceAdvance=$([double]$reference.advancePx)" +
                        " y901ColorPixels=$y901ColorPixels " +
                        "y901NewColorPixels=$y901NewColorPixels " +
                        "y901NewCategoryCount=$y901CategoryCount " +
                        "y901Ink=$([int]$y901Pixels.ink) " +
                        "y901AdvanceDelta=$([double]$y901Pixels.emojiAdvanceDeltaPx) " +
                        "titleWidth=$([double]$y901Pixels.titleWidth) " +
                        "reason=$([string]$colorEmoji.reason)"
                    )
                }
            }
        }
    }
    if ([bool]$summary.runtimeTextApplied -ne $true) {
        $problems += 'runtime 混合文本 set_text 未生效'
    }
    if ([int]$summary.runtimeTextErrors -ne 0) {
        $problems += "runtimeTextErrors=$([int]$summary.runtimeTextErrors)"
    }
    if ([int]$summary.textLength -le 0) {
        $problems += '混合文本为空'
    }
    $sampleWidth = [double]$summary.sampleWidth
    $sampleLines = [int]$summary.sampleLines
    $sampleRectLines = [int]$summary.sampleRectLines
    if ($sampleWidth -le 0) {
        $problems += '样本宽度为 0'
    }
    if ($sampleLines -lt 2) {
        $problems += "样本行数=$sampleLines（窄宽要求 >=2）"
    }
    if ($sampleRectLines -lt 2) {
        $problems += "Range 行数=$sampleRectLines（窄宽要求 >=2）"
    }
    if ([bool]$summary.sampleFontsReady -ne $true) {
        $problems += '浏览器样本字体未全部就绪'
    }
    if ([int]$summary.canvasWidth -le 0 -or [int]$summary.canvasHeight -le 0) {
        $problems += "canvas=$([int]$summary.canvasWidth)x$([int]$summary.canvasHeight)"
    }
    if ([int]$summary.runtimeRenderCalls -le 0) {
        $problems += "runtime renderCalls=$([int]$summary.runtimeRenderCalls)（要求 >0）"
    }
    if ([int]$summary.runtimeUploadedFrames -le 0) {
        $problems += "runtime uploadedFrames=$([int]$summary.runtimeUploadedFrames)（要求 >0）"
    }
    if ([bool]$summary.runtimeCanvasChanged -ne $true) {
        $problems += 'runtime canvas 在字体/混合文本换装后没有像素变化'
    }
    if ([int]$summary.runtimeCanvasInk -le 0) {
        $problems += "runtime canvas 采样墨量=$([int]$summary.runtimeCanvasInk)（要求 >0）"
    }

    if ($problems.Count -gt 0) {
        throw "探针断言失败：$($problems -join '；')；summary=$summaryText"
    }
} catch {
    $failure = $_.Exception.Message
} finally {
    if ($chromeProc -and -not $chromeProc.HasExited) {
        Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
    }
    if ($server -and -not $KeepServer -and -not $server.HasExited) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
    if ($profilePath) {
        $targetRoot = [IO.Path]::GetFullPath((Join-Path $root 'target'))
        $targetPrefix = $targetRoot.TrimEnd([IO.Path]::DirectorySeparatorChar) +
            [IO.Path]::DirectorySeparatorChar
        if ($profilePath.StartsWith($targetPrefix, [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $profilePath -Recurse -Force `
                -ErrorAction SilentlyContinue
        }
    }
    if (-not $KeepServer -and $temporaryServeRoot -and
        (Test-Path -LiteralPath $temporaryServeRoot)) {
        $resolvedServeRoot = [IO.Path]::GetFullPath($temporaryServeRoot)
        if ($resolvedServeRoot.StartsWith(
            $workspaceTargetPrefix,
            [StringComparison]::OrdinalIgnoreCase
        )) {
            Remove-Item -LiteralPath $resolvedServeRoot -Recurse -Force `
                -ErrorAction SilentlyContinue
        }
    }
}

if ($failure) {
    if ($summaryText) {
        Write-Output "PROBE_SUMMARY=$summaryText"
    }
    Write-Fail $failure
    if ($KeepServer -and $server -and -not $server.HasExited) {
        Write-Output "[web-shaping-smoke] 静态服务器保留：$pageUrl"
    }
    exit 1
}

$modeName = if ($FontErrorRegression) {
    'font-error-regression'
} elseif ($FallbackFirstRegression) {
    'fallback-first'
} elseif ($ColorEmojiPixelRegression) {
    'color-emoji-pixel'
} else {
    'normal'
}
$regressionDetail = if ($FontErrorRegression) {
    " invalidRejected=$([bool]$summary.invalidFallbackRejected)" +
    " invalidError=$([string]$summary.invalidFallbackError)" +
    " expectedConsoleErrors=$($consoleMessages.Count)"
} else {
    ''
}
$statsDetail = ''
if ($FallbackFirstRegression -and $null -ne $fontStats) {
    $statsMiB = Format-SmokeNumber -Value ([double]$fontStats.totalBytes / 1MB) -Format '0.00'
    $entrySummaries = @(
        $statsEntries | ForEach-Object {
            $fetchMs = Format-SmokeNumber -Value ([double]$_.fetchDurationMs)
            $installMs = Format-SmokeNumber -Value ([double]$_.installDurationMs)
            (
                "$([string]$_.id):$([string]$_.relativeToPrimary):$([long]$_.bytes)B" +
                ":fetch=${fetchMs}ms:install=${installMs}ms" +
                ":frames=$([long]$_.runtimeAfterSettle.renderCalls)" +
                "/upload=$([long]$_.runtimeAfterSettle.uploadedFrames)"
            )
        }
    )
    $statsDetail = (
        " statsBytes=$([long]$fontStats.totalBytes) statsMiB=$statsMiB" +
        " memory={$statsMemoryLabel}" +
        " entries=[$($entrySummaries -join '; ')]"
    )
}
$colorDetail = ''
if ($ColorEmojiPixelRegression -and $null -ne $colorEmoji) {
    $reference = $colorEmoji.reference
    $y901Color = $colorEmoji.y901
    $colorDetail = (
        " colorStatus=$([string]$colorEmoji.status)" +
        " colorFontBytes=$([long]$colorEmoji.bytes)" +
        " colorTables=$(@($colorEmoji.tableTags) -join ',')" +
        " referenceColorPixels=$([int]$reference.colorPixels)" +
        " referenceCategories=$([int]$reference.categoryCount)" +
        " referenceAdvance=$([double]$reference.advancePx)" +
        " referenceAdvanceAt22=$([double]$reference.advanceAt22Px)" +
        " y901ColorPixels=$([int]$y901Color.colorPixels)" +
        " y901NewColorPixels=$([int]$y901Color.newColorPixels)" +
        " y901NewCategories=$([int]$y901Color.newCategoryCount)" +
        " y901AdvanceDelta=$([double]$y901Color.emojiAdvanceDeltaPx)" +
        " y901TitleWidth=$([double]$y901Color.titleWidth)" +
        " y901TitleText=$([string]$y901Color.titleText)"
    )
}
Write-Output "PROBE_SUMMARY=$summaryText"
Write-Output (
    "[web-shaping-smoke] PASS: mode=$modeName fallback=$fallbackLoaded/$fallbackTotal " +
    "sample=${sampleWidth}px/${sampleLines} lines " +
    "textChars=$([int]$summary.textLength) " +
    "canvas=$([int]$summary.canvasWidth)x$([int]$summary.canvasHeight) " +
    "frames=$([int]$summary.runtimeRenderCalls)/upload=$([int]$summary.runtimeUploadedFrames) " +
    "ink=$([int]$summary.runtimeCanvasInk)$regressionDetail$statsDetail$colorDetail"
)
if ($KeepServer -and $server -and -not $server.HasExited) {
    Write-Output "[web-shaping-smoke] 静态服务器保留：$pageUrl"
}
exit 0
