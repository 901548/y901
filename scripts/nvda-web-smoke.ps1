# Web NVDA machine smoke: real Chrome focus + real NVDA speech events.
#
# This is not a human listening test. It proves that a real NVDA process,
# attached to a real non-headless Chrome window, speaks the focused Y901
# multiline TextArea proxy and the text driven by the existing CDP probe.
# The default path uses a real UIA pointer click into the proxy plus NVDA+Tab
# focus readback. `-Mirror` uses the experimental editable mirror, CDP typing,
# real UIA `SetFocus()`, and a read-only CDP verification pass.
#
# Usage:
#   powershell -NoProfile -File scripts/nvda-web-smoke.ps1
#   powershell -NoProfile -File scripts/nvda-web-smoke.ps1 -KeepOpen
#   powershell -NoProfile -File scripts/nvda-web-smoke.ps1 -Mirror
#
# The browser window must be visible for browser accessibility to reach NVDA.

param(
    [string]$Nvda = '',
    [string]$Chrome = '',
    [string]$Page = '',
    [string]$Log = "$env:TEMP\nvda-web-smoke.log",
    [string]$Config = "$env:TEMP\nvda-a11y-config",
    [string]$Profile = '',
    [string]$EvidenceOut = '',
    [string]$PageTitle = '',
    [int]$TimeoutMs = 30000,
    [switch]$Mirror,
    [switch]$KeepOpen
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
. (Join-Path $PSScriptRoot 'interactive-desktop-preflight.ps1')
$runToken = (Get-Date -Format 'yyyyMMdd-HHmmss') + '-' +
    [guid]::NewGuid().ToString('N').Substring(0, 8)

function Write-Step([string]$Message) {
    Write-Output "[nvda-web] $Message"
}

if (-not $Nvda) {
    $candidates = @(
        "$env:LOCALAPPDATA\NVDA-portable-20261201\nvda.exe",
        "$env:ProgramFiles\NVDA\nvda.exe",
        "${env:ProgramFiles(x86)}\NVDA\nvda.exe"
    )
    $Nvda = $candidates | Where-Object { Test-Path -LiteralPath $_ } |
        Select-Object -First 1
}
if (-not $Nvda) { throw '找不到 NVDA：用 -Nvda <path> 指定 nvda.exe' }

if (-not $Chrome) {
    $candidates = @(
        "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
        "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
        "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
    )
    $Chrome = $candidates | Where-Object { Test-Path -LiteralPath $_ } |
        Select-Object -First 1
}
if (-not $Chrome) { throw '找不到 Chrome/Edge：用 -Chrome <path> 指定浏览器' }

$desktopState = Get-Y901InteractiveDesktopState
if (-not $desktopState.Available) {
    Stop-Y901EnvSkip -Source 'nvda-web-smoke' -Reason $desktopState.Reason
}

$python = (Get-Command python -ErrorAction SilentlyContinue).Source
$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $python) { throw '需要 Python 启动静态服务器' }
if (-not $node) { throw '需要 Node.js >= 22 运行 CDP 探针' }

$probeMode = if ($Mirror) { 'nvda-editable-textarea' } else { 'textarea' }
$pageName = if ($Page) {
    $Page
} elseif ($Mirror) {
    'textarea-editable.html'
} else {
    'textarea.html'
}
$Page = $pageName
$bundleDir = if ($Mirror) { 'pkg-a11y-editable' } else { 'pkg-a11y' }
$bundlePath = Join-Path $root "www\$bundleDir\y901_shell.js"
if (-not (Test-Path -LiteralPath $bundlePath)) {
    if ($Mirror) {
        throw "缺少 www/$bundleDir；先运行 scripts/web-build.ps1 -EditableMirror -DevTools 或 scripts/web-editable-smoke.ps1"
    }
    throw '缺少 www/pkg-a11y；先运行 scripts/web-build.ps1 -A11y -DevTools'
}

$profileKind = if ($Mirror) { 'mirror' } else { 'native' }
$profileRoot = if ($Profile) {
    [IO.Path]::GetFullPath($Profile)
} else {
    Join-Path $root "target\nvda-web-$profileKind-profile"
}
$Profile = Join-Path $profileRoot "run-$runToken"
$profileCreated = $false
$profileCleanup = 'not-started'
$knownPageTitle = if ($Mirror) {
    'Y901 editable textarea ready'
} else {
    'Y901 textarea ready'
}
$expectedPageTitle = if ($PageTitle) {
    $PageTitle
} elseif ($Page -in @('textarea.html', 'textarea-editable.html')) {
    $knownPageTitle
} else {
    ''
}
if (-not $EvidenceOut) {
    $evidenceName = if ($Mirror) {
        'a11y-nvda-web-mirror-'
    } else {
        'a11y-nvda-web-'
    }
    $EvidenceOut = Join-Path $root (
        'docs\evidence\cross-platform\' + $evidenceName +
        (Get-Date -Format 'yyyy-MM-dd') + '.log'
    )
}
$evidenceDir = Split-Path -Parent $EvidenceOut
New-Item -ItemType Directory -Force -Path $evidenceDir | Out-Null

foreach ($path in @($Log)) {
    if (Test-Path -LiteralPath $path) {
        Remove-Item -LiteralPath $path -Force
    }
}
New-Item -ItemType Directory -Force -Path $Config | Out-Null

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Y901NvdaWebWin32 {
    [StructLayout(LayoutKind.Sequential)]
    public struct POINT {
        public int X;
        public int Y;
    }
    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")]
    public static extern bool BringWindowToTop(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern IntPtr SetFocus(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(
        IntPtr hWnd,
        out uint processId
    );
    [DllImport("kernel32.dll")]
    public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")]
    public static extern bool AttachThreadInput(
        uint idAttach,
        uint idAttachTo,
        bool fAttach
    );
    [DllImport("user32.dll")]
    public static extern void keybd_event(
        byte bVk,
        byte bScan,
        uint dwFlags,
        UIntPtr dwExtraInfo
    );
    [DllImport("user32.dll")]
    public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")]
    public static extern bool GetCursorPos(out POINT point);
    [DllImport("user32.dll")]
    public static extern void mouse_event(
        uint flags,
        uint dx,
        uint dy,
        uint data,
        UIntPtr extraInfo
    );
}
'@

function Protect-DiagnosticText([string]$Text) {
    if (-not $Text) { return '' }
    $redacted = $Text
    $redacted = [regex]::Replace(
        $redacted,
        '(?im)((?:password|passwd|secret|token|credential|sensitive|proxyValue)\s*=\s*)[^\r\n]+',
        '$1<redacted>'
    )
    $redacted = [regex]::Replace(
        $redacted,
        '(?i)("(?:password|passwd|secret|token|credential|sensitive|proxyValue)"\s*:\s*)("[^"]*"|[^,}\r\n]+)',
        '$1"<redacted>"'
    )
    return $redacted
}

function Limit-DiagnosticText([string]$Text, [int]$MaxLength = 200) {
    $value = Protect-DiagnosticText $Text
    if ($value.Length -gt $MaxLength) {
        return $value.Substring(0, $MaxLength) + '<truncated>'
    }
    return $value
}

function Get-NvdaLogLineCount {
    if (-not (Test-Path -LiteralPath $Log)) { return 0 }
    try {
        return @(Get-Content -LiteralPath $Log -ErrorAction Stop).Count
    } catch {
        return 0
    }
}

function ConvertFrom-NvdaSpeechLiteral([string]$Literal) {
    if (-not $Literal) { return '' }
    $backslash = [string][char]92
    $value = [regex]::Replace(
        $Literal,
        '\\u([0-9a-fA-F]{4})',
        [System.Text.RegularExpressions.MatchEvaluator]{
            param($match)
            return [string][char][Convert]::ToInt32(
                $match.Groups[1].Value,
                16
            )
        }
    )
    $value = $value.Replace($backslash + 'r' + $backslash + 'n', ' ')
    $value = $value.Replace($backslash + 'n', ' ')
    $value = $value.Replace($backslash + 'r', ' ')
    $value = $value.Replace($backslash + 't', ' ')
    $value = $value.Replace($backslash + "'", "'")
    $value = $value.Replace($backslash + '"', '"')
    $value = $value.Replace(
        $backslash + $backslash,
        [string][char]92
    )
    return $value
}

function Normalize-SpeechText([string]$Text) {
    if (-not $Text) { return '' }
    $normalized = $Text.Normalize([Text.NormalizationForm]::FormKC)
    return [regex]::Replace(
        $normalized,
        '[\s\u200B-\u200D\uFEFF\uFFFC\u2028\u2029]+',
        ''
    )
}

function Remove-NvdaSpeechChrome([string]$Text) {
    if (-not $Text) { return '' }
    $value = $Text
    foreach ($token in @(
        '应用程序',
        '备注',
        '编辑框',
        '文本输入框',
        '多行',
        '当前值：',
        '当前值:',
        '已聚焦',
        '只读',
        '文档',
        '图形',
        '工具栏',
        '按钮',
        '已折叠'
    )) {
        $value = $value.Replace($token, '')
    }
    return $value
}

function Get-NvdaSpeechEvents {
    param(
        [string]$Path,
        [int]$StartLine,
        [long]$FocusUnixMs,
        [long]$WindowEndUnixMs,
        [DateTime]$RunDate
    )
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    $matches = @(Select-String -LiteralPath $Path `
        -Pattern '^IO - speech\.speech\.speak \(\d{2}:\d{2}:\d{2}\.\d{3}\)' `
        -Context 0,1 -ErrorAction SilentlyContinue)
    $events = New-Object 'System.Collections.Generic.List[object]'
    $date = $RunDate.Date
    foreach ($match in $matches) {
        if (
            $StartLine -ge 0 -and
            [int]$match.LineNumber -le $StartLine
        ) {
            continue
        }
        $header = [regex]::Match(
            [string]$match.Line,
            '^IO - speech\.speech\.speak \((\d{2}):(\d{2}):(\d{2})\.(\d{3})\)'
        )
        if (-not $header.Success) { continue }
        $post = @($match.Context.PostContext)
        if ($post.Count -eq 0 -or -not $post[0]) { continue }
        $local = $date.AddHours([int]$header.Groups[1].Value).
            AddMinutes([int]$header.Groups[2].Value).
            AddSeconds([int]$header.Groups[3].Value).
            AddMilliseconds([int]$header.Groups[4].Value)
        $unixMs = [DateTimeOffset]::new(
            [DateTime]::SpecifyKind($local, [DateTimeKind]::Local)
        ).ToUnixTimeMilliseconds()
        if (
            $FocusUnixMs -gt 0 -and
            $unixMs -lt ($FocusUnixMs - 250)
        ) {
            continue
        }
        if ($WindowEndUnixMs -gt 0 -and $unixMs -gt $WindowEndUnixMs) {
            continue
        }
        $speechText = [string]$post[0]
        $withoutCommands = [regex]::Replace(
            $speechText,
            '[A-Za-z_][A-Za-z0-9_]*Command\s*\([^)]*\)',
            ''
        )
        $literals = @()
        foreach ($literalMatch in [regex]::Matches(
            $withoutCommands,
            "'((?:[^'\\]|\\.)*)'"
        )) {
            $literals += ConvertFrom-NvdaSpeechLiteral `
                $literalMatch.Groups[1].Value
        }
        $normalized = Normalize-SpeechText ($literals -join '')
        $events.Add([pscustomobject]@{
            lineNumber = [int]$match.LineNumber
            time = (
                $header.Groups[1].Value + ':' +
                $header.Groups[2].Value + ':' +
                $header.Groups[3].Value + '.' +
                $header.Groups[4].Value
            )
            unixMs = $unixMs
            text = $speechText
            normalized = $normalized
            valueNormalized = (Remove-NvdaSpeechChrome $normalized)
        })
    }
    return @($events)
}

function Find-SpeechValueSequence {
    param(
        [object[]]$Events,
        [string]$Expected,
        [int]$MaxEvents = 4,
        [int]$MaxGapMs = 2500
    )
    $none = [pscustomobject]@{
        matched = $false
        expected = $Expected
        joined = ''
        first = $null
        last = $null
        events = @()
    }
    $items = @($Events)
    if (-not $Expected -or $items.Count -eq 0) { return $none }
    for ($i = 0; $i -lt $items.Count; $i++) {
        $joined = ''
        for (
            $j = $i;
            $j -lt $items.Count -and ($j - $i) -lt $MaxEvents;
            $j++
        ) {
            if (
                $j -gt $i -and
                ([long]$items[$j].unixMs -
                    [long]$items[$j - 1].unixMs) -gt $MaxGapMs
            ) {
                break
            }
            $joined += [string]$items[$j].valueNormalized
            if ($joined.Contains($Expected)) {
                return [pscustomobject]@{
                    matched = $true
                    expected = $Expected
                    joined = $joined
                    first = $items[$i]
                    last = $items[$j]
                    events = @($items[$i..$j])
                }
            }
            if ($joined.Length -gt ($Expected.Length * 6 + 400)) {
                break
            }
        }
    }
    return $none
}

function Format-SpeechEvent([object]$Event) {
    if (-not $Event) { return '' }
    $text = Protect-DiagnosticText ([string]$Event.text)
    if ($text.Length -gt 1200) {
        $text = $text.Substring(0, 1200) + '<truncated>'
    }
    return (
        '[line={0} time={1} unixMs={2}] {3}' -f
        $Event.lineNumber,
        $Event.time,
        $Event.unixMs,
        $text
    )
}

function Stop-ProfileBrowserProcesses(
    [int]$RootPid,
    [string]$ProfilePath
) {
    $ids = New-Object 'System.Collections.Generic.HashSet[int]'
    foreach ($processId in @(Get-BrowserProcessIds $RootPid $ProfilePath)) {
        [void]$ids.Add([int]$processId)
    }
    try {
        $profilePattern = [regex]::Escape(
            [IO.Path]::GetFullPath($ProfilePath)
        )
        foreach ($process in @(Get-CimInstance Win32_Process `
            -ErrorAction Stop)) {
            if (
                [string]$process.Name -match '^(chrome|msedge)\.exe$' -and
                [string]$process.CommandLine -and
                [string]$process.CommandLine -match $profilePattern
            ) {
                [void]$ids.Add([int]$process.ProcessId)
            }
        }
    } catch {
        # 仅按 PID/父子关系收尾；不扩大匹配范围。
    }
    foreach ($processId in @($ids)) {
        $process = Get-Process -Id $processId -ErrorAction SilentlyContinue
        if (
            $process -and
            $process.ProcessName -match '^(chrome|msedge)$'
        ) {
            Stop-Process -Id $processId -Force -ErrorAction SilentlyContinue
        }
    }
    $deadline = (Get-Date).AddSeconds(8)
    while ((Get-Date) -lt $deadline) {
        $alive = @($ids | Where-Object {
            $process = Get-Process -Id $_ -ErrorAction SilentlyContinue
            $process -and $process.ProcessName -match '^(chrome|msedge)$'
        })
        if ($alive.Count -eq 0) { return }
        Start-Sleep -Milliseconds 200
    }
}

function Get-BrowserProcessIds([int]$RootPid, [string]$ProfilePath) {
    $ids = New-Object 'System.Collections.Generic.HashSet[int]'
    if ($RootPid -gt 0) {
        [void]$ids.Add($RootPid)
    }
    try {
        $all = @(Get-CimInstance Win32_Process -ErrorAction Stop)
        $profilePattern = [regex]::Escape(
            [IO.Path]::GetFullPath($ProfilePath)
        )
        $changed = $true
        while ($changed) {
            $changed = $false
            foreach ($process in $all) {
                $processId = [int]$process.ProcessId
                if ($ids.Contains($processId)) { continue }
                $parentId = [int]$process.ParentProcessId
                $commandLine = [string]$process.CommandLine
                if (
                    $ids.Contains($parentId) -or
                    ($commandLine -and $commandLine -match $profilePattern)
                ) {
                    [void]$ids.Add($processId)
                    $changed = $true
                }
            }
        }
    } catch {
        # CIM 不可用时仍保留启动进程本身；窗口查找随后会失败而不是猜窗口。
    }
    return @($ids | ForEach-Object { [int]$_ })
}

function Wait-CdpPageTarget(
    [int]$Port,
    [string]$ExpectedUrl,
    [string]$ExpectedTitle
) {
    $deadline = (Get-Date).AddSeconds(15)
    $last = ''
    while ((Get-Date) -lt $deadline) {
        try {
            $response = Invoke-WebRequest -UseBasicParsing `
                -Uri "http://127.0.0.1:$Port/json/list" -TimeoutSec 1
            if ($response.StatusCode -eq 200) {
                $targets = @($response.Content | ConvertFrom-Json)
                $matches = @($targets | Where-Object {
                    $_.type -eq 'page' -and $_.url -eq $ExpectedUrl
                })
                if ($matches.Count -gt 1) {
                    return [pscustomobject]@{
                        ok = $false
                        url = ''
                        title = ''
                        error = 'multiple exact page targets'
                    }
                }
                if ($matches.Count -eq 1) {
                    $target = $matches[0]
                    if (
                        $ExpectedTitle -and
                        [string]$target.title -ne $ExpectedTitle
                    ) {
                        $last = 'title=' + [string]$target.title
                    } else {
                        return [pscustomobject]@{
                            ok = $true
                            url = [string]$target.url
                            title = [string]$target.title
                            error = ''
                        }
                    }
                } else {
                    $last = "page-targets=$($targets.Count)"
                }
            }
        } catch {
            $last = $_.Exception.Message
        }
        Start-Sleep -Milliseconds 100
    }
    return [pscustomobject]@{
        ok = $false
        url = ''
        title = ''
        error = "exact CDP target not found; last=$last"
    }
}

function Remove-CurrentProfile {
    if (-not $profileCreated) { return 'not-created' }
    if ($KeepOpen) { return 'retained-keep-open' }
    $target = [IO.Path]::GetFullPath($Profile)
    $base = [IO.Path]::GetFullPath($profileRoot)
    $separator = [IO.Path]::DirectorySeparatorChar
    if (
        $target -eq $base -or
        -not $target.StartsWith(
            $base + $separator,
            [StringComparison]::OrdinalIgnoreCase
        )
    ) {
        return 'skipped-unsafe-path'
    }
    $lastError = ''
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline) {
        try {
            Remove-Item -LiteralPath $target -Recurse -Force -ErrorAction Stop
            return 'removed'
        } catch {
            $lastError = $_.Exception.Message
            Start-Sleep -Milliseconds 300
        }
    }
    return 'failed=' + $lastError
}

function Dismiss-NvdaUpdateDialog {
    $rootElement = [System.Windows.Automation.AutomationElement]::RootElement
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::NameProperty,
        'NVDA 更新'
    )
    $update = $rootElement.FindFirst(
        [System.Windows.Automation.TreeScope]::Children,
        $condition
    )
    if ($update) {
        $update.SetFocus()
        [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
        Start-Sleep -Milliseconds 800
        return $true
    }
    return $false
}

function Find-BrowserWindowHandle(
    [int]$BrowserPid,
    [string]$ProfilePath,
    [string]$ExpectedTitle
) {
    $deadline = (Get-Date).AddSeconds(15)
    $titleNeedle = $ExpectedTitle
    $lastCandidates = @()
    while ((Get-Date) -lt $deadline) {
        $processIds = @(Get-BrowserProcessIds $BrowserPid $ProfilePath)
        $profilePattern = [regex]::Escape(
            [IO.Path]::GetFullPath($ProfilePath)
        )
        try {
            $profileIds = @(Get-CimInstance Win32_Process `
                -ErrorAction Stop |
                Where-Object {
                    $_.CommandLine -and
                    $_.CommandLine -match $profilePattern
                } |
                Select-Object -ExpandProperty ProcessId)
        } catch {
            $profileIds = @()
        }
        $allowedIds = @(
            @($processIds) + @($profileIds) |
                Sort-Object -Unique
        )
        $windows = @(Get-Process -ErrorAction SilentlyContinue |
            Where-Object {
                $_.MainWindowHandle -ne 0 -and
                $_.ProcessName -match '^(chrome|msedge)$' -and
                $allowedIds -contains $_.Id
            }
        )
        $candidateSummary = @($windows | ForEach-Object {
            [ordered]@{
                pid = $_.Id
                title = $_.MainWindowTitle
            }
        })
        $lastCandidates = $candidateSummary
        $matches = if ($titleNeedle) {
            @($windows | Where-Object {
                $_.MainWindowTitle -and
                $_.MainWindowTitle.IndexOf(
                    $titleNeedle,
                    [StringComparison]::OrdinalIgnoreCase
                ) -ge 0
            })
        } else {
            # 没有可核对的页面标题时，只接受本次启动进程集合里唯一的
            # 顶层浏览器窗口；绝不回退到任意 Chrome/Edge 窗口。
            @($windows)
        }
        if ($matches.Count -gt 1) {
            return [pscustomobject]@{
                ok = $false
                handle = [IntPtr]::Zero
                processId = 0
                title = ''
                candidates = $candidateSummary
                error = if ($titleNeedle) {
                    'multiple browser windows matched the expected title'
                } else {
                    'multiple browser windows belong to this launch'
                }
            }
        }
        if ($matches.Count -eq 1) {
            $window = $matches[0]
            return [pscustomobject]@{
                ok = $true
                handle = [IntPtr]$window.MainWindowHandle
                processId = $window.Id
                title = $window.MainWindowTitle
                candidates = $candidateSummary
                error = ''
            }
        }
        Start-Sleep -Milliseconds 200
    }
    return [pscustomobject]@{
        ok = $false
        handle = [IntPtr]::Zero
        processId = 0
        title = ''
        candidates = $lastCandidates
        error = if ($titleNeedle) {
            'no browser window title matched this launch'
        } else {
            'no unique browser window belonged to this launch'
        }
    }
}

function Force-BrowserForeground([IntPtr]$Hwnd, [int]$BrowserPid) {
    if ($Hwnd -eq [IntPtr]::Zero) { return $false }
    $currentThread = [Y901NvdaWebWin32]::GetCurrentThreadId()
    $foreground = [Y901NvdaWebWin32]::GetForegroundWindow()
    $unused = [uint32]0
    $foregroundThread = [Y901NvdaWebWin32]::GetWindowThreadProcessId(
        $foreground,
        [ref]$unused
    )
    $attached = $false
    if ($foregroundThread -ne 0 -and $foregroundThread -ne $currentThread) {
        $attached = [Y901NvdaWebWin32]::AttachThreadInput(
            $currentThread,
            $foregroundThread,
            $true
        )
    }
    try {
        # Alt press/release releases Windows' foreground lock for this handoff.
        [Y901NvdaWebWin32]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)
        [Y901NvdaWebWin32]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
        [Y901NvdaWebWin32]::ShowWindow($Hwnd, 9) | Out-Null
        [Y901NvdaWebWin32]::BringWindowToTop($Hwnd) | Out-Null
        [Y901NvdaWebWin32]::SetForegroundWindow($Hwnd) | Out-Null
        [Y901NvdaWebWin32]::SetFocus($Hwnd) | Out-Null
        Start-Sleep -Milliseconds 200
        $actual = [Y901NvdaWebWin32]::GetForegroundWindow()
        if ($actual -eq $Hwnd) { return $true }
        $actualPid = [uint32]0
        [Y901NvdaWebWin32]::GetWindowThreadProcessId(
            $actual,
            [ref]$actualPid
        ) | Out-Null
        return ($BrowserPid -gt 0 -and $actualPid -eq [uint32]$BrowserPid)
    } finally {
        if ($attached) {
            [Y901NvdaWebWin32]::AttachThreadInput(
                $currentThread,
                $foregroundThread,
                $false
            ) | Out-Null
        }
    }
}

function Find-UiaEditTarget(
    [IntPtr]$Hwnd,
    [string]$Name,
    [string]$ExpectedAutomationId
) {
    if ($Hwnd -eq [IntPtr]::Zero) {
        return [pscustomobject]@{
            element = $null
            candidates = @()
            error = 'window handle is zero'
        }
    }
    try {
        $window = [System.Windows.Automation.AutomationElement]::FromHandle(
            $Hwnd
        )
    } catch {
        return [pscustomobject]@{
            element = $null
            candidates = @()
            error = $_.Exception.Message
        }
    }
    if (-not $window) {
        return [pscustomobject]@{
            element = $null
            candidates = @()
            error = 'UIA window element unavailable'
        }
    }
    $nameCondition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::NameProperty,
        $Name
    )
    $typeCondition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::Edit
    )
    $condition = New-Object System.Windows.Automation.AndCondition(
        $nameCondition,
        $typeCondition
    )
    try {
        $elements = @($window.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            $condition
        ))
    } catch {
        return [pscustomobject]@{
            element = $null
            candidates = @()
            error = $_.Exception.Message
        }
    }
    $candidateSummary = @()
    $selected = $null
    $exactMatches = New-Object 'System.Collections.Generic.List[object]'
    $lookupError = ''
    foreach ($element in $elements) {
        try {
            $current = $element.Current
            $automationId = [string]$current.AutomationId
            $candidateSummary += [ordered]@{
                automationId = $automationId
                name = [string]$current.Name
                className = [string]$current.ClassName
                offscreen = [bool]$current.IsOffscreen
                keyboardFocus = [bool]$current.HasKeyboardFocus
            }
            # The hidden native proxies also call themselves "备注". Never
            # let them win over the visible mirrored textbox.
            if ($automationId -match '(?i)^y901-ime($|-)') {
                continue
            }
            if ($ExpectedAutomationId) {
                if ($automationId -eq $ExpectedAutomationId) {
                    $exactMatches.Add($element)
                }
                continue
            }
            if ([bool]$current.IsOffscreen) { continue }
            if (-not $selected) {
                $selected = $element
            }
        } catch {
            # A stale UIA element must not abort the search.
        }
    }
    if ($ExpectedAutomationId) {
        if ($exactMatches.Count -eq 0) {
            $lookupError = "exact UIA target '$ExpectedAutomationId' not found"
        } elseif ($exactMatches.Count -eq 1) {
            $selected = $exactMatches[0]
        } else {
            # 同一窗口里若残留旧文档/旧实例的同名目标，优先唯一可见项；
            # 仍不唯一就拒绝，避免把证据绑到隐藏页或旧标签页。
            $visible = @($exactMatches | Where-Object {
                try {
                    -not [bool]$_.Current.IsOffscreen
                } catch {
                    $false
                }
            })
            if ($visible.Count -eq 1) {
                $selected = $visible[0]
            } else {
                $lookupError = (
                    "multiple exact UIA targets for '$ExpectedAutomationId'"
                )
            }
        }
    }
    return [pscustomobject]@{
        element = $selected
        candidates = $candidateSummary
        error = $lookupError
    }
}

function Focus-UiaEditByHandle(
    [IntPtr]$Hwnd,
    [string]$Name,
    [string]$ExpectedAutomationId
) {
    $lookup = Find-UiaEditTarget $Hwnd $Name $ExpectedAutomationId
    if (-not $lookup.element) {
        return [ordered]@{
            found = $false
            focused = $false
            offscreen = $true
            automationId = ''
            setFocusAt = ''
            setFocusUnixMs = 0
            focusReturnedAt = ''
            focusVerifiedAt = ''
            candidates = $lookup.candidates
            error = $lookup.error
        }
    }
    $selectedId = $lookup.element.Current.AutomationId
    $selectedOffscreen = $false
    try {
        $selectedOffscreen = [bool]$lookup.element.Current.IsOffscreen
    } catch {
        $selectedOffscreen = $true
    }
    $requestedAt = [DateTimeOffset]::Now
    try {
        $lookup.element.SetFocus()
        $returnedAt = [DateTimeOffset]::Now
        $focused = $false
        $focusError = ''
        $deadline = (Get-Date).AddSeconds(3)
        while ((Get-Date) -lt $deadline) {
            $again = Find-UiaEditTarget $Hwnd $Name $ExpectedAutomationId
            if ($again.element) {
                try {
                    if ([bool]$again.element.Current.HasKeyboardFocus) {
                        $focused = $true
                        break
                    }
                } catch {
                    $focusError = $_.Exception.Message
                }
            } elseif ($again.error) {
                $focusError = $again.error
            }
            Start-Sleep -Milliseconds 100
        }
        if ($focused) { $focusError = '' }
        $verifiedAt = [DateTimeOffset]::Now
        return [ordered]@{
            found = $true
            focused = $focused
            offscreen = $selectedOffscreen
            automationId = $selectedId
            setFocusAt = $requestedAt.ToString('o')
            setFocusUnixMs = $requestedAt.ToUnixTimeMilliseconds()
            focusReturnedAt = $returnedAt.ToString('o')
            focusVerifiedAt = $verifiedAt.ToString('o')
            candidates = $lookup.candidates
            error = $focusError
        }
    } catch {
        return [ordered]@{
            found = $true
            focused = $false
            offscreen = $selectedOffscreen
            automationId = $selectedId
            setFocusAt = $requestedAt.ToString('o')
            setFocusUnixMs = $requestedAt.ToUnixTimeMilliseconds()
            focusReturnedAt = ''
            focusVerifiedAt = ''
            candidates = $lookup.candidates
            error = $_.Exception.Message
        }
    }
}

function Report-NvdaFocus {
    # NVDA+Tab reports the current focus. Use real OS key events so the screen
    # reader performs the readback instead of trusting DOM/CDP state.
    [Y901NvdaWebWin32]::keybd_event(0x2D, 0x52, 1, [UIntPtr]::Zero)
    [Y901NvdaWebWin32]::keybd_event(0x09, 0x0F, 0, [UIntPtr]::Zero)
    [Y901NvdaWebWin32]::keybd_event(0x09, 0x0F, 2, [UIntPtr]::Zero)
    [Y901NvdaWebWin32]::keybd_event(0x2D, 0x52, 3, [UIntPtr]::Zero)
}

function Click-UiaEditByHandle(
    [IntPtr]$Hwnd,
    [string]$Name,
    [string]$ExpectedAutomationId
) {
    $lookup = Find-UiaEditTarget $Hwnd $Name $ExpectedAutomationId
    if (-not $lookup.element) {
        return [ordered]@{
            clicked = $false
            focused = $false
            offscreen = $true
            clickAt = ''
            clickUnixMs = 0
            automationId = ''
            candidates = $lookup.candidates
            error = $lookup.error
        }
    }
    $selectedId = $lookup.element.Current.AutomationId
    $selectedOffscreen = $false
    try {
        $selectedOffscreen = [bool]$lookup.element.Current.IsOffscreen
    } catch {
        $selectedOffscreen = $true
    }
    $rect = $lookup.element.Current.BoundingRectangle
    if ($rect.IsEmpty -or $rect.Width -le 0 -or $rect.Height -le 0) {
        return [ordered]@{
            clicked = $false
            focused = $false
            offscreen = $selectedOffscreen
            clickAt = ''
            clickUnixMs = 0
            automationId = $selectedId
            candidates = $lookup.candidates
            error = 'empty bounding rectangle'
        }
    }
    $old = [Y901NvdaWebWin32+POINT]::new()
    [Y901NvdaWebWin32]::GetCursorPos([ref]$old) | Out-Null
    $x = [int]($rect.Left + $rect.Width / 2)
    $y = [int]($rect.Top + $rect.Height / 2)
    try {
        [Y901NvdaWebWin32]::SetCursorPos($x, $y) | Out-Null
        Start-Sleep -Milliseconds 120
        $clickAt = [DateTimeOffset]::Now
        [Y901NvdaWebWin32]::mouse_event(
            0x0002, 0, 0, 0, [UIntPtr]::Zero
        )
        [Y901NvdaWebWin32]::mouse_event(
            0x0004, 0, 0, 0, [UIntPtr]::Zero
        )
        $focused = $false
        $focusError = ''
        $deadline = (Get-Date).AddSeconds(3)
        while ((Get-Date) -lt $deadline) {
            $again = Find-UiaEditTarget $Hwnd $Name $ExpectedAutomationId
            if ($again.element) {
                try {
                    if ([bool]$again.element.Current.HasKeyboardFocus) {
                        $focused = $true
                        break
                    }
                } catch {
                    $focusError = $_.Exception.Message
                }
            } elseif ($again.error) {
                $focusError = $again.error
            }
            Start-Sleep -Milliseconds 100
        }
        if ($focused) { $focusError = '' }
        $verifiedAt = [DateTimeOffset]::Now
        return [ordered]@{
            clicked = $true
            focused = $focused
            offscreen = $selectedOffscreen
            x = $x
            y = $y
            clickAt = $clickAt.ToString('o')
            clickUnixMs = $clickAt.ToUnixTimeMilliseconds()
            focusVerifiedAt = $verifiedAt.ToString('o')
            automationId = $selectedId
            candidates = $lookup.candidates
            error = $focusError
        }
    } catch {
        $failedAt = [DateTimeOffset]::Now
        return [ordered]@{
            clicked = $false
            focused = $false
            offscreen = $selectedOffscreen
            clickAt = $failedAt.ToString('o')
            clickUnixMs = $failedAt.ToUnixTimeMilliseconds()
            automationId = $selectedId
            candidates = $lookup.candidates
            error = $_.Exception.Message
        }
    } finally {
        [Y901NvdaWebWin32]::SetCursorPos($old.X, $old.Y) | Out-Null
    }
}

$server = $null
$browserProc = $null
$nvdaProc = $null
$probeText = ''
$probeResult = $null
$readbackText = ''
$readbackResult = $null
$browserWindow = $null
$cdpTarget = $null
$uiaNote = $null
$uiaClick = $null
$speechEvents = @()
$speechLogStartLine = -1
$speechEvidenceEligible = $false
$speechWindowEndUnixMs = [long]0
$uiaFocusUnixMs = [long]0
$nvdaFocusReportUnixMs = [long]0
$browserForegrounded = $false
$profileCreated = $false
$profileCleanup = 'not-started'
$failureMessages = [System.Collections.Generic.List[string]]::new()
$startedAt = Get-Date

try {
    $port = 8900 + (Get-Random -Maximum 200)
    $url = "http://127.0.0.1:$port/$Page?nvdaRun=$runToken"
    $server = Start-Process -FilePath $python `
        -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
        -WorkingDirectory (Join-Path $root 'www') -PassThru -WindowStyle Hidden
    $ready = $false
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline) {
        try {
            $response = Invoke-WebRequest -UseBasicParsing `
                -Uri $url -TimeoutSec 1
            if ($response.StatusCode -eq 200) {
                $ready = $true
                break
            }
        } catch {
            Start-Sleep -Milliseconds 100
        }
    }
    if (-not $ready) { throw "静态服务器未就绪：端口 $port" }

    New-Item -ItemType Directory -Force -Path $Profile | Out-Null
    $profileCreated = $true
    $devtools = Join-Path $Profile 'DevToolsActivePort'
    if (Test-Path -LiteralPath $devtools) {
        Remove-Item -LiteralPath $devtools -Force
    }
    $browserArgs = @(
        '--no-first-run',
        '--no-default-browser-check',
        '--disable-extensions',
        '--force-renderer-accessibility',
        '--window-size=1100,760',
        '--remote-debugging-port=0',
        '--remote-allow-origins=*',
        "--user-data-dir=`"$Profile`"",
        $url
    )
    $browserProc = Start-Process -FilePath $Chrome -ArgumentList $browserArgs `
        -PassThru
    Write-Step "browser pid=$($browserProc.Id) profile=$Profile url=$url"

    $debugPort = 0
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline) {
        if (Test-Path -LiteralPath $devtools) {
            $first = Get-Content -LiteralPath $devtools -TotalCount 1 `
                -ErrorAction SilentlyContinue
            if ($first -and [int]::TryParse($first, [ref]$debugPort)) {
                break
            }
        }
        Start-Sleep -Milliseconds 100
    }
    if ($debugPort -le 0) { throw '浏览器调试端口未就绪' }
    Write-Step "debug-port=$debugPort"

    $cdpTarget = Wait-CdpPageTarget $debugPort $url $expectedPageTitle
    if (-not $cdpTarget.ok) {
        $failureMessages.Add(
            'CDP_TARGET_INVALID=' + (Protect-DiagnosticText $cdpTarget.error)
        )
        Write-Step "CDP target rejected: $($cdpTarget.error)"
    } else {
        Write-Step "CDP target title=$($cdpTarget.title) url=$($cdpTarget.url)"
    }

    $nvdaProc = Start-Process -FilePath $Nvda `
        -ArgumentList @('-m', '-f', $Log, '-l', '12', '-c', $Config) `
        -PassThru -WindowStyle Hidden
    Write-Step "nvda pid=$($nvdaProc.Id)"
    $deadline = (Get-Date).AddSeconds(20)
    $nvdaReady = $false
    while ((Get-Date) -lt $deadline) {
        if (Test-Path -LiteralPath $Log) {
            if (Select-String -LiteralPath $Log -Pattern 'NVDA initialized' `
                -Quiet -ErrorAction SilentlyContinue) {
                $nvdaReady = $true
                break
            }
        }
        Start-Sleep -Milliseconds 200
    }
    if (-not $nvdaReady) {
        $failureMessages.Add('NVDA_NOT_INITIALIZED')
    } else {
        Write-Step 'NVDA initialized'
        Start-Sleep -Seconds 2
    }
    if (Dismiss-NvdaUpdateDialog) {
        Write-Step 'dismissed NVDA update dialog'
        Start-Sleep -Seconds 1
    }

    $browserWindow = Find-BrowserWindowHandle `
        $browserProc.Id $Profile $expectedPageTitle
    $hwnd = if ($browserWindow.ok) {
        [IntPtr]$browserWindow.handle
    } else {
        [IntPtr]::Zero
    }
    if ($hwnd -ne [IntPtr]::Zero) {
        $browserForegrounded = Force-BrowserForeground `
            $hwnd $browserWindow.processId
        Write-Step "browser foregrounded=$browserForegrounded hwnd=$hwnd pid=$($browserWindow.processId)"
        if (-not $browserForegrounded) {
            $failureMessages.Add('BROWSER_FOREGROUND_FAILED')
            Write-Step 'browser foreground verification failed'
        }
        Start-Sleep -Seconds 2
    } else {
        $candidateText = if ($browserWindow.candidates.Count -gt 0) {
            ($browserWindow.candidates |
                ForEach-Object { "$($_.pid):$($_.title)" }) -join ' | '
        } else {
            'none'
        }
        $failureMessages.Add(
            'BROWSER_WINDOW_NOT_FOUND=' +
            (Protect-DiagnosticText $browserWindow.error) +
            '; candidates=' + (Protect-DiagnosticText $candidateText)
        )
    }

    $probeAllowed = $cdpTarget.ok -and ($hwnd -ne [IntPtr]::Zero)
    $probeExit = -1
    if ($probeAllowed) {
        Write-Step "run CDP page=$Page mode=$probeMode mirror=$($Mirror.IsPresent)"
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $probeText = (& $node 'scripts\web-cdp-probe.mjs' "$debugPort" `
            $url "$TimeoutMs" $probeMode 2>&1 | Out-String)
        $probeExit = $LASTEXITCODE
        $ErrorActionPreference = $prevEap
        if ($probeExit -ne 0) {
            $failureMessages.Add("CDP_PROBE_EXIT=$probeExit")
        }
        Write-Step "CDP probe exit=$probeExit"
        if ($probeExit -eq 0) {
            $probeLine = @($probeText -split "`r?`n" |
                Where-Object { $_ -match '^CDP_RESULT=' } |
                Select-Object -Last 1)
            if ($probeLine.Count -eq 0 -or -not $probeLine[0]) {
                $failureMessages.Add('CDP_RESULT_MISSING')
            } else {
                try {
                    $probeResult = $probeLine[0].Substring(
                        'CDP_RESULT='.Length
                    ) | ConvertFrom-Json
                } catch {
                    $failureMessages.Add(
                        'CDP_RESULT_INVALID=' + $_.Exception.Message
                    )
                }
            }
        }
    } else {
        $failureMessages.Add('CDP_PROBE_SKIPPED_TARGET_OR_WINDOW_INVALID')
        Write-Step 'CDP probe skipped: exact target/window not established'
    }

    $uiaTargetId = if ($Mirror) {
        'y901-a11y-note-in'
    } else {
        'y901-ime-multiline'
    }
    $uiaAllowed = (
        $browserForegrounded -and
        $cdpTarget -and $cdpTarget.ok -and
        $nvdaReady -and
        $hwnd -ne [IntPtr]::Zero
    )
    if ($Mirror -and $probeResult -and $uiaAllowed) {
        Write-Step 'UIA focus: 备注（真实无障碍焦点）'
        $speechLogStartLine = Get-NvdaLogLineCount
        $uiaNote = Focus-UiaEditByHandle $hwnd '备注' $uiaTargetId
        if (-not $uiaNote.found) {
            $failureMessages.Add(
                'UIA_NOTE_NOT_FOUND=' +
                (Protect-DiagnosticText $uiaNote.error) +
                '; candidates=' +
                (Protect-DiagnosticText (
                    $uiaNote.candidates | ConvertTo-Json -Compress
                ))
            )
        } elseif ($uiaNote.error) {
            $failureMessages.Add(
                'UIA_NOTE_FOCUS_ERROR=' +
                (Protect-DiagnosticText $uiaNote.error)
            )
        }
        if (
            $uiaNote.found -eq $true -and
            $uiaNote.focused -eq $true -and
            -not $uiaNote.error
        ) {
            $speechEvidenceEligible = $true
            if ($uiaNote.setFocusUnixMs -gt 0) {
                $uiaFocusUnixMs = [long]$uiaNote.setFocusUnixMs
            }
            Write-Step "UIA SetFocus at=$($uiaNote.setFocusAt) verified=$($uiaNote.focusVerifiedAt) offscreen=$($uiaNote.offscreen)"
            Write-Step 'NVDA+Tab focus readback (mirror)'
            $nvdaFocusReportUnixMs = [DateTimeOffset]::Now.ToUnixTimeMilliseconds()
            Report-NvdaFocus
            Start-Sleep -Seconds 2
        } else {
            if ($uiaNote.focused -ne $true) {
                $failureMessages.Add('UIA_NOTE_FOCUS_NOT_VERIFIED')
            }
            if ($uiaNote.offscreen -eq $true) {
                $failureMessages.Add('UIA_NOTE_OFFSCREEN')
            }
        }

        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $readbackText = (& $node 'scripts\web-cdp-probe.mjs' "$debugPort" `
            $url "$TimeoutMs" 'nvda-editable-read' 2>&1 | Out-String)
        $readbackExit = $LASTEXITCODE
        $ErrorActionPreference = $prevEap
        if ($readbackExit -ne 0) {
            $failureMessages.Add("CDP_READBACK_EXIT=$readbackExit")
        } else {
            $readbackLine = @($readbackText -split "`r?`n" |
                Where-Object { $_ -match '^CDP_RESULT=' } |
                Select-Object -Last 1)
            if ($readbackLine.Count -eq 0 -or -not $readbackLine[0]) {
                $failureMessages.Add('CDP_READBACK_RESULT_MISSING')
            } else {
                try {
                    $readbackResult = $readbackLine[0].Substring(
                        'CDP_RESULT='.Length
                    ) | ConvertFrom-Json
                } catch {
                    $failureMessages.Add(
                        'CDP_READBACK_RESULT_INVALID=' + $_.Exception.Message
                    )
                }
            }
        }
        Write-Step "CDP readback exit=$readbackExit"
    } elseif (-not $Mirror -and $uiaAllowed) {
        Write-Step 'UIA click: 备注（真实指针焦点）'
        $speechLogStartLine = Get-NvdaLogLineCount
        $uiaClick = Click-UiaEditByHandle $hwnd '备注' $uiaTargetId
        if (-not $uiaClick.clicked) {
            $failureMessages.Add(
                'UIA_CLICK_FAILED=' +
                (Protect-DiagnosticText $uiaClick.error) +
                '; candidates=' +
                (Protect-DiagnosticText (
                    $uiaClick.candidates | ConvertTo-Json -Compress
                ))
            )
        } elseif ($uiaClick.focused -ne $true) {
            $failureMessages.Add(
                'UIA_CLICK_FOCUS_NOT_VERIFIED=' +
                (Protect-DiagnosticText $uiaClick.error) +
                '; candidates=' +
                (Protect-DiagnosticText (
                    $uiaClick.candidates | ConvertTo-Json -Compress
                ))
            )
        } else {
            $speechEvidenceEligible = $true
            if ($uiaClick.clickUnixMs -gt 0) {
                $uiaFocusUnixMs = [long]$uiaClick.clickUnixMs
            }
            Write-Step "UIA click at=$($uiaClick.clickAt) verified=$($uiaClick.focusVerifiedAt)"
            Write-Step 'NVDA+Tab focus readback'
            $nvdaFocusReportUnixMs = [DateTimeOffset]::Now.ToUnixTimeMilliseconds()
            Report-NvdaFocus
            Start-Sleep -Seconds 2
        }
    } elseif (-not $uiaAllowed) {
        $failureMessages.Add('UIA_EVIDENCE_SKIPPED_NO_FOREGROUND_OR_TARGET')
        Write-Step 'UIA/speech evidence skipped: foreground/target/NVDA not ready'
    } else {
        $failureMessages.Add('UIA_EVIDENCE_SKIPPED_NO_PROBE_RESULT')
        Write-Step 'UIA/speech evidence skipped: probe result missing'
    }
    Start-Sleep -Seconds 5
    $speechWindowEndUnixMs = [DateTimeOffset]::Now.ToUnixTimeMilliseconds()
} catch {
    $scriptError = Protect-DiagnosticText $_.Exception.Message
    $failureMessages.Add('SCRIPT_EXCEPTION=' + $scriptError)
    if ($speechWindowEndUnixMs -le 0) {
        $speechWindowEndUnixMs = [DateTimeOffset]::Now.ToUnixTimeMilliseconds()
    }
    Write-Step "script exception: $scriptError"
} finally {
    if ($nvdaProc -and -not $nvdaProc.HasExited) {
        & $Nvda -q 2>$null | Out-Null
        Start-Sleep -Seconds 2
        if (-not $nvdaProc.HasExited) {
            Stop-Process -Id $nvdaProc.Id -Force -ErrorAction SilentlyContinue
        }
    }
    if (-not $KeepOpen) {
        $rootPid = if ($browserProc) { [int]$browserProc.Id } else { 0 }
        Stop-ProfileBrowserProcesses $rootPid $Profile
    }
    if ($server -and -not $server.HasExited) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
    $profileCleanup = Remove-CurrentProfile
}

# Only speech emitted after the UIA focus handoff and inside this run's
# bounded window is admissible. Never fall back to a whole-log scan.
if ($Log -and (Test-Path -LiteralPath $Log)) {
    $speechEvidencePattern = '备注|替换|Y901|第一行|第二行|nvda|镜'
    $speechEvents = @(Get-NvdaSpeechEvents `
        -Path $Log `
        -StartLine $speechLogStartLine `
        -FocusUnixMs $uiaFocusUnixMs `
        -WindowEndUnixMs $speechWindowEndUnixMs `
        -RunDate $startedAt |
        Where-Object {
            $_.text -match $speechEvidencePattern -and
            $_.text -notmatch '(?i)magpie|ChatGPT|HF_ENDPOINT|pwsh|NVDA 更新'
        })
}

if (-not $speechEvidenceEligible) {
    $failureMessages.Add('SPEECH_EVIDENCE_NOT_ELIGIBLE')
}
if ($speechEvents.Count -eq 0) {
    $failureMessages.Add('NO_FOCUS_WINDOW_SPEECH')
}

$expectedInitial = "第一行`n第二行"
$expectedTyped = $expectedInitial + 'nvda镜'
$expectedSpeechValue = if ($Mirror) {
    Normalize-SpeechText '第一行 第二行nvda镜'
} else {
    Normalize-SpeechText '替换 完成'
}
$valueProof = Find-SpeechValueSequence `
    -Events $speechEvents `
    -Expected $expectedSpeechValue `
    -MaxEvents 4
if (-not $valueProof.matched) {
    $failureMessages.Add(
        'SPEECH_FINAL_VALUE_MISSING=' + $expectedSpeechValue
    )
}

$speechFieldProof = @($speechEvents | Where-Object {
    $_.normalized.Contains('备注')
}).Count -gt 0
if ($Mirror) {
    if (-not $speechFieldProof) {
        $failureMessages.Add('SPEECH_FIELD_NAME_MISSING=备注')
    }
} else {
    # The default path must prove the current value in one event together
    # with field/current-value semantics. Do not let a bare "替换" event plus
    # an unrelated "完成 已选择" state announcement assemble a false pass.
    $defaultValueProof = @($speechEvents | Where-Object {
        $_.normalized.Contains('替换完成') -and (
            $_.normalized.Contains('备注') -or
            $_.normalized.Contains('当前值')
        )
    }).Count -gt 0
    if (-not $defaultValueProof) {
        $failureMessages.Add('SPEECH_CURRENT_VALUE_MISSING=替换完成')
    }
}

$mirrorChecks = [ordered]@{}
if ($Mirror) {
    $probeInitial = if ($probeResult) { $probeResult.initial } else { $null }
    $probeTyped = if ($probeResult) { $probeResult.typed } else { $null }
    $mirrorChecks = [ordered]@{
        cdpResult = ($null -ne $probeResult)
        readbackResult = ($null -ne $readbackResult)
        initialText = (
            $probeInitial -and
            $probeInitial.text -eq $expectedInitial -and
            $probeInitial.mirrorText -eq $expectedInitial
        )
        widgetChanged = (
            $probeTyped -and
            $probeInitial -and
            $probeTyped.text -ne $probeInitial.text
        )
        widgetText = (
            $probeTyped -and $probeTyped.text -eq $expectedTyped
        )
        mirrorDomText = (
            $probeTyped -and $probeTyped.mirrorText -eq $expectedTyped
        )
        axValue = (
            $probeTyped -and $probeTyped.axValue -eq $expectedTyped
        )
        uiaTargetExact = (
            $uiaNote -and
            $uiaNote.found -eq $true -and
            $uiaNote.automationId -eq 'y901-a11y-note-in'
        )
        uiaTargetVisible = (
            $uiaNote -and $uiaNote.offscreen -eq $false
        )
        uiaFocusEstablished = (
            $uiaNote -and
            $uiaNote.found -eq $true -and
            $uiaNote.focused -eq $true -and
            -not $uiaNote.error
        )
        readbackText = (
            $readbackResult -and $readbackResult.text -eq $expectedTyped
        )
        readbackMirrorDomText = (
            $readbackResult -and
            $readbackResult.mirrorText -eq $expectedTyped
        )
        readbackAxValue = (
            $readbackResult -and $readbackResult.axValue -eq $expectedTyped
        )
        readbackMirrorFocused = (
            $readbackResult -and
            $readbackResult.mirrorActive -eq $true -and
            $readbackResult.axName -eq '备注' -and
            $readbackResult.axMultiline -eq $true
        )
        readbackProxyFocusIsolated = (
            $readbackResult -and
            $readbackResult.proxyAxFocused -eq $false -and
            $readbackResult.textareaAxFocused -eq $false
        )
        mirrorFocused = (
            $probeTyped -and $probeTyped.mirrorActive -eq $true
        )
        proxyFocusIsolated = (
            $probeTyped -and
            $probeTyped.proxyAxFocused -eq $false -and
            $probeTyped.textareaAxFocused -eq $false
        )
        speechFieldName = $speechFieldProof
        speechFinalValue = [bool]$valueProof.matched
    }
    foreach ($entry in $mirrorChecks.GetEnumerator()) {
        if (-not $entry.Value) {
            $failureMessages.Add("MIRROR_CHECK_FAILED=$($entry.Key)")
        }
    }
}

$result = if ($failureMessages.Count -eq 0) {
    if ($Mirror) {
        'NVDA_WEB_MIRROR_SMOKE_OK'
    } else {
        'NVDA_WEB_SMOKE_OK'
    }
} else {
    if ($Mirror) {
        'NVDA_WEB_MIRROR_SMOKE_FAILED'
    } else {
        'NVDA_WEB_SMOKE_FAILED'
    }
}
$scope = if ($Mirror) {
    @(
        '覆盖：真实 NVDA 进程、真实非 headless Chrome 窗口、实验性 web-editable-mirror 多行 TextArea、CDP ASCII 键入与中文提交、Chrome UIA 对备注的真实 `SetFocus()`、正文 DOM/AX 持久化，以及在焦点后时间窗内对最终值语义的 speech.speak 断言。',
        '断言：镜像路径要求焦点后出现完整“第一行 第二行nvda镜”或可证明等价的连续事件，并且只读 CDP 回读的 widget/DOM/AX 值一致；仅出现“镜/备注”不再通过。',
        '边界：CDP 合成输入不等于真实 OS 输入法候选窗；机器语音事件不等于人耳对重音、停顿、自然度的主观验收；也不是 Safari/macOS 验收。',
        '边界：语音事件来自 NVDA debug 日志；未使用扬声器回环/ASR。'
    ) -join "`n"
} else {
    @(
        '覆盖：真实 NVDA 进程、真实非 headless Chrome 窗口、Chrome 焦点事件、Y901 B2 多行 TextArea 代理、CDP 组字/换行/全选替换、UIA 实际鼠标点击与 NVDA+Tab 焦点读回。',
        '断言：默认路径要求焦点后时间窗内的单条事件同时包含字段/当前值语义和“替换 完成”，不接受仅靠旧标签页/旧语音的 token 匹配。',
        '边界：不是人耳对重音、停顿、语音自然度的主观验收；也不是 Safari/macOS 或真实 OS 输入法候选窗验收。',
        '边界：语音事件来自 NVDA debug 日志；未使用扬声器回环/ASR。'
    ) -join "`n"
}
$mirrorCheckText = if ($Mirror) {
    @($mirrorChecks.GetEnumerator() | ForEach-Object {
        "{0}={1}" -f $_.Key, $_.Value
    }) -join "`n"
} else {
    '不适用（默认隐藏原生代理路径）'
}
$probeEvidence = @($probeText -split "`r?`n" |
    Where-Object { $_ -match '^(CDP_RESULT|CDP_ERROR)=' } |
    ForEach-Object { Limit-DiagnosticText $_ 1600 }) -join "`n"
if (-not $probeEvidence) { $probeEvidence = '(no CDP_RESULT/CDP_ERROR)' }
$readbackEvidence = @($readbackText -split "`r?`n" |
    Where-Object { $_ -match '^(CDP_RESULT|CDP_ERROR)=' } |
    ForEach-Object { Limit-DiagnosticText $_ 1600 }) -join "`n"
if (-not $readbackEvidence) {
    $readbackEvidence = '(no CDP_RESULT/CDP_ERROR)'
}
$readbackEvidence = Limit-DiagnosticText $readbackEvidence 3000
$uiaNoteEvidence = if ($uiaNote) {
    Limit-DiagnosticText (($uiaNote | ConvertTo-Json -Compress) -join '') 2400
} else {
    'null'
}
$uiaClickEvidence = if ($uiaClick) {
    Limit-DiagnosticText (($uiaClick | ConvertTo-Json -Compress) -join '') 2400
} else {
    'null'
}
$cdpTargetEvidence = if ($cdpTarget) {
    Limit-DiagnosticText (($cdpTarget | ConvertTo-Json -Compress) -join '') 1200
} else {
    'null'
}
$browserWindowEvidence = if ($browserWindow) {
    $windowTitle = Limit-DiagnosticText ([string]$browserWindow.title) 160
    $candidates = @($browserWindow.candidates | ForEach-Object {
        [ordered]@{
            pid = $_.pid
            title = (Limit-DiagnosticText ([string]$_.title) 160)
        }
    })
    Limit-DiagnosticText (((
        [ordered]@{
            ok = $browserWindow.ok
            handle = [string]$browserWindow.handle
            processId = $browserWindow.processId
            title = $windowTitle
            candidates = $candidates
        } | ConvertTo-Json -Depth 4 -Compress
    )) -join '') 3200
} else {
    'null'
}
$uiaEvidenceText = if ($Mirror) {
    @(
        '## UIA 真实焦点 + 只读 CDP',
        ('uiaNote=' + $uiaNoteEvidence),
        ('uiaFocusUnixMs=' + $uiaFocusUnixMs),
        ('nvdaFocusReportUnixMs=' + $nvdaFocusReportUnixMs),
        ('readback=' + $readbackEvidence)
    ) -join "`n"
} elseif ($uiaClick) {
    @(
        '## UIA 实际指针焦点',
        ('uiaClick=' + $uiaClickEvidence),
        ('uiaFocusUnixMs=' + $uiaFocusUnixMs),
        ('nvdaFocusReportUnixMs=' + $nvdaFocusReportUnixMs)
    ) -join "`n"
} else {
    '不适用'
}
$speechEvidenceText = if ($speechEvents.Count -gt 0) {
    @($speechEvents | ForEach-Object { Format-SpeechEvent $_ }) -join "`n"
} else {
    '(no speech events in focus window)'
}
$valueProofText = if ($valueProof.matched) {
    (
        'matched expected={0} firstLine={1} lastLine={2} ' +
        'firstTime={3} lastTime={4} joined={5}'
    ) -f
    $valueProof.expected,
    $valueProof.first.lineNumber,
    $valueProof.last.lineNumber,
    $valueProof.first.time,
    $valueProof.last.time,
    (Limit-DiagnosticText $valueProof.joined 800)
} else {
    'not-matched expected=' + $expectedSpeechValue
}
$evidence = @(
    $(if ($Mirror) {
        '# Web NVDA 镜像机器验收（真实 NVDA + 真实 Chrome + 可编辑镜像）'
    } else {
        '# Web NVDA 机器验收（真实 NVDA + 真实 Chrome 焦点事件）'
    }),
    '# 工具：scripts/nvda-web-smoke.ps1',
    ('# 时间：' + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss')),
    ('# 耗时：{0:N1}s' -f ((Get-Date) - $startedAt).TotalSeconds),
    '',
    '## 环境',
    "NVDA=$Nvda",
    "Chrome=$Chrome",
    "config=$Config",
    "page=$Page",
    "mode=$probeMode",
    "bundle=www/$bundleDir/y901_shell.js",
    "mirror=$($Mirror.IsPresent)",
    "runToken=$runToken",
    "profile=$Profile",
    "profileCleanup=$profileCleanup",
    '',
    '## 范围与边界',
    $scope,
    '',
    '## 本次窗口绑定',
    ('cdpTarget=' + $cdpTargetEvidence),
    ('browserWindow=' + $browserWindowEvidence),
    ('browserForegrounded=' + $browserForegrounded),
    ('speechLogStartLine=' + $speechLogStartLine),
    ('uiaFocusUnixMs=' + $uiaFocusUnixMs),
    ('nvdaFocusReportUnixMs=' + $nvdaFocusReportUnixMs),
    ('speechWindowEndUnixMs=' + $speechWindowEndUnixMs),
    '',
    '## CDP 探针',
    $probeEvidence,
    '',
    $uiaEvidenceText,
    '',
    '## 镜像双断言',
    $mirrorCheckText,
    '',
    '## speech 最终值证明',
    $valueProofText,
    '',
    '## NVDA speech.speak（仅本次焦点后时间窗）',
    $speechEvidenceText,
    '',
    '## 结果',
    $result,
    ($failureMessages -join "`n")
) -join "`n"
[System.IO.File]::WriteAllText(
    $EvidenceOut,
    $evidence + "`n",
    [System.Text.UTF8Encoding]::new($false)
)
Write-Step "evidence=$EvidenceOut"
Write-Step "speech-events=$($speechEvents.Count)"
if ($speechEvents.Count -gt 0) {
    $speechEvents | ForEach-Object {
        Write-Output "[nvda-web] speech: $(Format-SpeechEvent $_)"
    }
}
Write-Step "profile-cleanup=$profileCleanup"
Write-Output $result
if ($failureMessages.Count -gt 0) {
    $failureMessages | ForEach-Object { Write-Output "[nvda-web] FAIL: $_" }
    exit 1
}
