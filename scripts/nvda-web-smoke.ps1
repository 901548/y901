# Web NVDA machine smoke: real Chrome focus + real NVDA speech events.
#
# This is not a human listening test. It proves that a real NVDA process,
# attached to a real non-headless Chrome window, speaks the focused Y901
# multiline TextArea proxy and the text driven by the existing CDP probe.
#
# Usage:
#   powershell -NoProfile -File scripts/nvda-web-smoke.ps1
#   powershell -NoProfile -File scripts/nvda-web-smoke.ps1 -KeepOpen
#
# The browser window must be visible for browser accessibility to reach NVDA.

param(
    [string]$Nvda = '',
    [string]$Chrome = '',
    [string]$Page = 'textarea.html',
    [string]$Log = "$env:TEMP\nvda-web-smoke.log",
    [string]$Config = "$env:TEMP\nvda-a11y-config",
    [string]$Profile = '',
    [string]$EvidenceOut = '',
    [int]$TimeoutMs = 30000,
    [switch]$KeepOpen
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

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

$python = (Get-Command python -ErrorAction SilentlyContinue).Source
$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $python) { throw '需要 Python 启动静态服务器' }
if (-not $node) { throw '需要 Node.js >= 22 运行 CDP 探针' }
if (-not (Test-Path -LiteralPath (Join-Path $root 'www\pkg-a11y\y901_shell.js'))) {
    throw '缺少 www/pkg-a11y；先运行 scripts/web-build.ps1 -A11y'
}

if (-not $Profile) {
    $Profile = Join-Path $root 'target\chrome-nvda-web-profile'
}
if (-not $EvidenceOut) {
    $EvidenceOut = Join-Path $root (
        'docs\evidence\cross-platform\a11y-nvda-web-' +
        (Get-Date -Format 'yyyy-MM-dd') + '.log'
    )
}
$evidenceDir = Split-Path -Parent $EvidenceOut
New-Item -ItemType Directory -Force -Path $evidenceDir | Out-Null
New-Item -ItemType Directory -Force -Path $Profile | Out-Null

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
}
'@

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

function Find-BrowserWindowHandle {
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline) {
        $windows = Get-Process |
            Where-Object {
                $_.MainWindowHandle -ne 0 -and
                $_.ProcessName -match '^(chrome|msedge)$'
            }
        $window = $windows |
            Where-Object { $_.MainWindowTitle -like '*Y901*' } |
            Select-Object -First 1
        if (-not $window) {
            $window = $windows | Select-Object -First 1
        }
        if ($window) {
            return [IntPtr]$window.MainWindowHandle
        }
        Start-Sleep -Milliseconds 200
    }
    return [IntPtr]::Zero
}

function Force-BrowserForeground([IntPtr]$Hwnd) {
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
        $ok = [Y901NvdaWebWin32]::SetForegroundWindow($Hwnd)
        [Y901NvdaWebWin32]::SetFocus($Hwnd) | Out-Null
        return $ok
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

$server = $null
$browserProc = $null
$nvdaProc = $null
$probeText = ''
$speechLines = @()
$failureMessages = [System.Collections.Generic.List[string]]::new()
$startedAt = Get-Date

try {
    $port = 8900 + (Get-Random -Maximum 200)
    $server = Start-Process -FilePath $python `
        -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
        -WorkingDirectory (Join-Path $root 'www') -PassThru -WindowStyle Hidden
    $ready = $false
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline) {
        try {
            $response = Invoke-WebRequest -UseBasicParsing `
                -Uri "http://127.0.0.1:$port/$Page" -TimeoutSec 1
            if ($response.StatusCode -eq 200) {
                $ready = $true
                break
            }
        } catch {
            Start-Sleep -Milliseconds 100
        }
    }
    if (-not $ready) { throw "静态服务器未就绪：端口 $port" }

    $devtools = Join-Path $Profile 'DevToolsActivePort'
    if (Test-Path -LiteralPath $devtools) {
        Remove-Item -LiteralPath $devtools -Force
    }
    $url = "http://127.0.0.1:$port/$Page"
    $browserArgs = @(
        '--no-first-run',
        '--no-default-browser-check',
        '--disable-extensions',
        '--force-renderer-accessibility',
        '--window-size=1100,760',
        '--remote-debugging-port=0',
        '--remote-allow-origins=*',
        "--user-data-dir=$Profile",
        $url
    )
    $browserProc = Start-Process -FilePath $Chrome -ArgumentList $browserArgs `
        -PassThru
    Write-Step "browser pid=$($browserProc.Id) url=$url"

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

    $hwnd = Find-BrowserWindowHandle
    if ($hwnd -ne [IntPtr]::Zero) {
        $foregrounded = Force-BrowserForeground $hwnd
        Write-Step "browser foregrounded=$foregrounded hwnd=$hwnd"
        Start-Sleep -Seconds 2
    } else {
        $failureMessages.Add('BROWSER_WINDOW_NOT_FOUND')
    }

    Write-Step "run CDP page=$Page mode=textarea"
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $probeText = (& $node 'scripts\web-cdp-probe.mjs' "$debugPort" `
        $Page "$TimeoutMs" 'textarea' 2>&1 | Out-String)
    $probeExit = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($probeExit -ne 0) {
        $failureMessages.Add("CDP_PROBE_EXIT=$probeExit")
    }
    Write-Step "CDP probe exit=$probeExit"
    Start-Sleep -Seconds 5
} finally {
    if ($nvdaProc -and -not $nvdaProc.HasExited) {
        & $Nvda -q 2>$null | Out-Null
        Start-Sleep -Seconds 2
        if (-not $nvdaProc.HasExited) {
            Stop-Process -Id $nvdaProc.Id -Force -ErrorAction SilentlyContinue
        }
    }
    if (-not $KeepOpen) {
        $profilePattern = [regex]::Escape($Profile)
        $chromePids = @(Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" |
            Where-Object { $_.CommandLine -match $profilePattern } |
            Select-Object -ExpandProperty ProcessId)
        foreach ($chromePid in $chromePids) {
            Stop-Process -Id $chromePid -Force -ErrorAction SilentlyContinue
        }
        if ($browserProc -and -not $browserProc.HasExited) {
            Stop-Process -Id $browserProc.Id -Force -ErrorAction SilentlyContinue
        }
    }
    if ($server -and -not $server.HasExited) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
}

if (Test-Path -LiteralPath $Log) {
    $matches = Select-String -LiteralPath $Log `
        -Pattern '^IO - speech\.speech\.speak' -Context 0,1
    $allSpeech = @($matches | ForEach-Object { $_.Context.PostContext })
    $speechLines = @($allSpeech | Where-Object {
        $_ -match '备注|第一行|第二行|文本输入框|编辑|多行|替换|完成|tail' -and
        $_ -notmatch 'magpie|ChatGPT|HF_ENDPOINT|pwsh|NVDA 更新'
    })
}

$required = @('备注', '编辑框', '第一行', '第二行', '替换 完成', 'tail')
$missing = @($required | Where-Object {
    $needle = $_
    -not ($speechLines | Where-Object { $_ -like "*$needle*" })
})
if ($missing.Count -gt 0) {
    $failureMessages.Add('MISSING_SPEECH=' + ($missing -join ','))
}
if ($speechLines.Count -eq 0) {
    $failureMessages.Add('NO_Y901_SPEECH')
}

$result = if ($failureMessages.Count -eq 0) {
    'NVDA_WEB_SMOKE_OK'
} else {
    'NVDA_WEB_SMOKE_FAILED'
}
$scope = @(
    '覆盖：真实 NVDA 进程、真实非 headless Chrome 窗口、Chrome 焦点事件、Y901 B2 多行 TextArea 代理、CDP 组字/换行/全选替换。',
    '边界：不是人耳对重音、停顿、语音自然度的主观验收；也不是 Safari/macOS 或真实 OS 输入法候选窗验收。',
    '边界：语音事件来自 NVDA debug 日志；未使用扬声器回环/ASR。'
) -join "`n"
$evidence = @(
    '# Web NVDA 机器验收（真实 NVDA + 真实 Chrome 焦点事件）',
    '# 工具：scripts/nvda-web-smoke.ps1',
    ('# 时间：' + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss')),
    ('# 耗时：{0:N1}s' -f ((Get-Date) - $startedAt).TotalSeconds),
    '',
    '## 环境',
    "NVDA=$Nvda",
    "Chrome=$Chrome",
    "config=$Config",
    "page=$Page",
    "profile=$Profile",
    '',
    '## 范围与边界',
    $scope,
    '',
    '## CDP 探针',
    $probeText.Trim(),
    '',
    '## NVDA speech.speak（过滤到 Y901）',
    ($speechLines -join "`n"),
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
Write-Step "speech-lines=$($speechLines.Count)"
if ($speechLines.Count -gt 0) {
    $speechLines | ForEach-Object { Write-Output "[nvda-web] speech: $_" }
}
Write-Output $result
if ($failureMessages.Count -gt 0) {
    $failureMessages | ForEach-Object { Write-Output "[nvda-web] FAIL: $_" }
    exit 1
}
