# 真实 Windows 微软拼音验收（非合成 IME 消息）。
#
# 固定靶子是 `ime_acceptance`：UIA 名称「备注」与「补充备注」的两个单行
# TextInput。脚本用真实 SendInput 键盘事件驱动系统微软拼音，检查：
#   - 拼音 preedit 出现时 `SoPY_Comp` 候选窗真实存在、绑定目标 PID/UI 线程且靠近输入框；
#   - preedit 不进入 UIA value，未提交前不会把拼音写进正文；
#   - A（备注）组字未提交时切到 B（补充备注）再切回 A，旧 preedit 不泄漏；
#   - 切到 B 后 B 的 UIA value 仍为空，证明旧组合串没有落入另一个 TextInput；
#   - 提交「你好」「世界」、Ctrl+A 全选替换与 Backspace 删除；
#   - 候选窗随光标右移，而不是固定钉在窗口一角。
#
# 用法：
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/win32-ime-acceptance.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/win32-ime-acceptance.ps1 -NoBuild -OutputDir target/win32-ime
#
# 桌面锁屏/安全桌面或未安装微软拼音时输出 SKIP[ENV] 并退出 0；其他失败退出 1。
# 证据默认写入 target/win32-ime/。该脚本不会修改 B 的值，也不会在失败时伪造 PASS。
param(
    [switch]$NoBuild,
    [string]$OutputDir = 'target/win32-ime',
    [int]$TimeoutSec = 30,
    [switch]$KeepWindow
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'interactive-desktop-preflight.ps1')

$currentHead = ''
$currentDirty = -1
if (Get-Command git -ErrorAction SilentlyContinue) {
    $currentHead = ((& git -C $root rev-parse HEAD 2>$null) -join '').Trim()
    if ($LASTEXITCODE -ne 0) { $currentHead = '' }
    $dirtyEntries = @(& git -C $root status --porcelain 2>$null)
    if ($LASTEXITCODE -eq 0) { $currentDirty = $dirtyEntries.Count }
}
$scriptHash = (Get-FileHash -LiteralPath $PSCommandPath -Algorithm SHA256).Hash
$scriptPath = [System.IO.Path]::GetFullPath($PSCommandPath)
$executablePath = ''

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

if (-not ('Y901Win32Ime' -as [type])) {
Add-Type @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

public static class Y901Win32Ime {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    public struct POINT { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public UIntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MOUSEINPUT {
        public int dx;
        public int dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public UIntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct HARDWAREINPUT {
        public uint uMsg;
        public ushort wParamL;
        public ushort wParamH;
    }

    [StructLayout(LayoutKind.Explicit)]
    public struct INPUTUNION {
        [FieldOffset(0)] public MOUSEINPUT mi;
        [FieldOffset(0)] public KEYBDINPUT ki;
        [FieldOffset(0)] public HARDWAREINPUT hi;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT {
        public uint type;
        public INPUTUNION u;
    }

    public class WindowInfo {
        public long Hwnd;
        public long OwnerHwnd;
        public int ProcessId;
        public uint ThreadId;
        public string ProcessName = "";
        public string ClassName = "";
        public string Title = "";
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    public const uint INPUT_KEYBOARD = 1;
    public const uint KEYEVENTF_KEYUP = 0x0002;
    public const uint KEYEVENTF_EXTENDEDKEY = 0x0001;
    public const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
    public const uint MOUSEEVENTF_LEFTUP = 0x0004;

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

    [DllImport("user32.dll")]
    public static extern uint MapVirtualKeyW(uint uCode, uint uMapType);

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

    [DllImport("user32.dll")]
    public static extern bool BringWindowToTop(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern IntPtr SetFocus(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);

    [DllImport("kernel32.dll")]
    public static extern uint GetCurrentThreadId();

    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    public static extern bool SetCursorPos(int x, int y);

    [DllImport("user32.dll")]
    public static extern bool GetCursorPos(out POINT p);

    [DllImport("user32.dll")]
    public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc callback, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);

    [DllImport("user32.dll")]
    public static extern IntPtr GetWindow(IntPtr hWnd, uint command);

    [DllImport("user32.dll")]
    public static extern uint GetDpiForWindow(IntPtr hWnd);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int count);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetClassName(IntPtr hWnd, StringBuilder text, int count);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);

    public static void Key(ushort vk, bool up) {
        INPUT[] inputs = new INPUT[1];
        inputs[0].type = INPUT_KEYBOARD;
        inputs[0].u.ki.wVk = vk;
        inputs[0].u.ki.wScan = (ushort)MapVirtualKeyW(vk, 0);
        uint flags = up ? KEYEVENTF_KEYUP : 0;
        if (vk == 0x5C) flags |= KEYEVENTF_EXTENDEDKEY;
        inputs[0].u.ki.dwFlags = flags;
        if (SendInput(1, inputs, Marshal.SizeOf(typeof(INPUT))) != 1) {
            throw new Exception("SendInput key failed: " + Marshal.GetLastWin32Error());
        }
    }

    public static void Click(int x, int y) {
        POINT old;
        GetCursorPos(out old);
        SetCursorPos(x, y);
        mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, UIntPtr.Zero);
        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, UIntPtr.Zero);
        SetCursorPos(old.X, old.Y);
    }

    public static RECT Rect(IntPtr hwnd) {
        RECT rect;
        if (!GetWindowRect(hwnd, out rect)) {
            throw new Exception("GetWindowRect failed: " + Marshal.GetLastWin32Error());
        }
        return rect;
    }

    public static List<WindowInfo> Windows() {
        List<WindowInfo> list = new List<WindowInfo>();
        EnumWindows(delegate(IntPtr hwnd, IntPtr lparam) {
            if (!IsWindowVisible(hwnd)) return true;
            WindowInfo info = new WindowInfo();
            info.Hwnd = hwnd.ToInt64();
            StringBuilder title = new StringBuilder(512);
            StringBuilder cls = new StringBuilder(512);
            GetWindowText(hwnd, title, title.Capacity);
            GetClassName(hwnd, cls, cls.Capacity);
            info.Title = title.ToString();
            info.ClassName = cls.ToString();
            uint pid;
            info.ThreadId = GetWindowThreadProcessId(hwnd, out pid);
            info.ProcessId = (int)pid;
            info.OwnerHwnd = GetWindow(hwnd, 4).ToInt64();
            try { info.ProcessName = Process.GetProcessById((int)pid).ProcessName; } catch {}
            RECT rect;
            if (GetWindowRect(hwnd, out rect)) {
                info.Left = rect.Left;
                info.Top = rect.Top;
                info.Right = rect.Right;
                info.Bottom = rect.Bottom;
            }
            list.Add(info);
            return true;
        }, IntPtr.Zero);
        return list;
    }

    public static bool Activate(IntPtr hwnd) {
        ShowWindow(hwnd, 9);
        IntPtr foreground = GetForegroundWindow();
        uint foregroundPid = 0;
        uint foregroundThread = 0;
        if (foreground != IntPtr.Zero) {
            foregroundThread = GetWindowThreadProcessId(foreground, out foregroundPid);
        }
        uint targetThread = 0;
        uint targetPid = 0;
        targetThread = GetWindowThreadProcessId(hwnd, out targetPid);
        uint currentThread = GetCurrentThreadId();
        bool attachedForeground = foregroundThread != 0 &&
            foregroundThread != currentThread &&
            AttachThreadInput(currentThread, foregroundThread, true);
        bool attachedTarget = targetThread != currentThread &&
            targetThread != foregroundThread &&
            AttachThreadInput(currentThread, targetThread, true);
        try {
            try { Key(0x12, false); Key(0x12, true); } catch {}
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
        } finally {
            if (attachedTarget) AttachThreadInput(currentThread, targetThread, false);
            if (attachedForeground) AttachThreadInput(currentThread, foregroundThread, false);
        }
        return GetForegroundWindow() == hwnd;
    }
}
'@
}

$outputPath = if ([System.IO.Path]::IsPathRooted($OutputDir)) {
    $OutputDir
} else {
    Join-Path $root $OutputDir
}
New-Item -ItemType Directory -Force -Path $outputPath | Out-Null
$logPath = Join-Path $outputPath 'win32-ime-acceptance.log'
$resultPath = Join-Path $outputPath 'win32-ime-result.json'
$failurePath = Join-Path $outputPath 'win32-ime-failure.json'
$skipPath = Join-Path $outputPath 'win32-ime-skip.json'
foreach ($stale in @($logPath, $resultPath, $failurePath, $skipPath,
        (Join-Path $outputPath 'win32-ime-preedit.png'),
        (Join-Path $outputPath 'win32-ime-committed.png'))) {
    Remove-Item -LiteralPath $stale -Force -ErrorAction SilentlyContinue
}

function Write-ImeSkipEvidence([string]$Reason) {
    $skip = [ordered]@{
        mode = 'win32-ime-skip'
        status = 'SKIP'
        timestampUtc = [DateTime]::UtcNow.ToString('o')
        provenance = [ordered]@{
            head = $currentHead
            worktreeDirty = $currentDirty
            scriptSha256 = $scriptHash
            scriptPath = $scriptPath
            generatedAtUtc = [DateTime]::UtcNow.ToString('o')
        }
        source = 'win32-ime-acceptance'
        reason = $Reason
        sessionId = (Get-Process -Id $PID).SessionId
    }
    [System.IO.File]::WriteAllText(
        $skipPath,
        ($skip | ConvertTo-Json -Depth 6) + [Environment]::NewLine,
        ([System.Text.UTF8Encoding]::new($false))
    )
}

function Skip-ImeEnvironment([string]$Reason) {
    try {
        Write-ImeSkipEvidence -Reason $Reason
    } catch {
        Write-Host "[win32-ime] WARN: skip evidence write failed: $($_.Exception.Message)"
    }
    Stop-Y901EnvSkip -Source 'win32-ime-acceptance' -Reason $Reason
}

$desktop = Get-Y901InteractiveDesktopState
if (-not $desktop.Available) {
    Skip-ImeEnvironment -Reason $desktop.Reason
}

function Log([string]$message) {
    $line = "[win32-ime] $message"
    Write-Host $line
    [System.IO.File]::AppendAllText(
        $logPath,
        $line + [Environment]::NewLine,
        ([System.Text.UTF8Encoding]::new($false))
    )
}

function Tap-Key([int]$vk, [int]$delay = 45) {
    [Y901Win32Ime]::Key([uint16]$vk, $false)
    Start-Sleep -Milliseconds $delay
    [Y901Win32Ime]::Key([uint16]$vk, $true)
    Start-Sleep -Milliseconds $delay
}

function Send-Letter([char]$ch) {
    Tap-Key ([int][char]::ToUpperInvariant($ch)) 35
}

function Send-ShiftTap {
    Tap-Key 0x10 70
}

function Send-WinSpace {
    [Y901Win32Ime]::Key(0x5B, $false)
    Start-Sleep -Milliseconds 90
    Tap-Key 0x20 65
    [Y901Win32Ime]::Key(0x5B, $true)
    Start-Sleep -Milliseconds 400
}

function Send-CtrlSpace {
    [Y901Win32Ime]::Key(0x11, $false)
    Start-Sleep -Milliseconds 60
    Tap-Key 0x20 60
    [Y901Win32Ime]::Key(0x11, $true)
    Start-Sleep -Milliseconds 350
}

function Send-CtrlA {
    [Y901Win32Ime]::Key(0x11, $false)
    Start-Sleep -Milliseconds 50
    Tap-Key 0x41 35
    [Y901Win32Ime]::Key(0x11, $true)
    Start-Sleep -Milliseconds 100
}

function Send-Escape {
    Tap-Key 0x1B 60
}

function Send-Space {
    Tap-Key 0x20 70
}

function Send-Backspace {
    Tap-Key 0x08 50
}

function Wait-Until {
    param(
        [scriptblock]$Probe,
        [int]$TimeoutMs = 3000,
        [string]$Label = 'condition'
    )
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        $value = & $Probe
        if ($value) { return $value }
        Start-Sleep -Milliseconds 50
    }
    throw "timeout waiting for $Label"
}

function Get-Window([IntPtr]$hwnd) {
    $rootElement = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
    if (-not $rootElement) { throw "UIA window not found for hwnd=$($hwnd.ToInt64())" }
    return $rootElement
}

function Find-Edit([IntPtr]$hwnd, [string]$name) {
    return Wait-Until {
        Get-EditNow $hwnd $name
    } -TimeoutMs 10000 -Label "UIA Edit [$name]"
}

function Get-EditNow([IntPtr]$hwnd, [string]$name) {
    $rootElement = Get-Window $hwnd
    $typeCondition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::Edit
    )
    $nameCondition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty,
        $name
    )
    $condition = [System.Windows.Automation.AndCondition]::new($typeCondition, $nameCondition)
    $element = $rootElement.FindFirst(
        [System.Windows.Automation.TreeScope]::Descendants,
        $condition
    )
    if (-not $element) { throw "UIA Edit [$name] not found" }
    return $element
}

function Get-EditValue([IntPtr]$hwnd, [string]$name) {
    $lastError = $null
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        try {
            $element = Get-EditNow $hwnd $name
            $pattern = $element.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
            return $pattern.Current.Value
        } catch {
            $lastError = $_
            Start-Sleep -Milliseconds 50
        }
    }
    throw "UIA value [$name] unavailable: $($lastError.Exception.Message)"
}

function Get-ControlRect($element) {
    $rect = $element.Current.BoundingRectangle
    if ($rect.Width -le 0 -or $rect.Height -le 0) {
        throw "control has an empty UIA rect: $($element.Current.Name)"
    }
    return [pscustomobject]@{
        Left = [int][Math]::Round($rect.Left)
        Top = [int][Math]::Round($rect.Top)
        Right = [int][Math]::Round($rect.Right)
        Bottom = [int][Math]::Round($rect.Bottom)
    }
}

function Get-FocusedName {
    try {
        return [System.Windows.Automation.AutomationElement]::FocusedElement.Current.Name
    } catch {
        return ''
    }
}

function Focus-Control([IntPtr]$hwnd, [string]$name) {
    $element = Get-EditNow $hwnd $name
    $rect = Get-ControlRect $element
    $beforeWindows = @(Get-ImeWindows).Count
    $beforeFocus = Get-FocusedName
    [Y901Win32Ime]::Click(
        [int](($rect.Left + $rect.Right) / 2),
        [int](($rect.Top + $rect.Bottom) / 2)
    )
    Start-Sleep -Milliseconds 300
    $focused = Get-FocusedName
    if ($focused -ne $name) {
        throw "failed to focus [$name], current focus=[$focused]"
    }
    Log "focus click [$beforeFocus] -> [$name] candidateWindows=$beforeWindows->$(@(Get-ImeWindows).Count)"
}

function Get-ImeWindows {
    $targetProcessId = [int]$script:TargetProcessId
    $targetThreadId = [uint32]$script:TargetThreadId
    @([Y901Win32Ime]::Windows() | Where-Object {
            $_.ClassName -eq 'SoPY_Comp' -and
            ($targetProcessId -le 0 -or $_.ProcessId -eq $targetProcessId) -and
            ($targetThreadId -eq 0 -or $_.ThreadId -eq $targetThreadId) -and
            ($_.Right - $_.Left) -gt 0 -and
            ($_.Bottom - $_.Top) -gt 0
        })
}

function Wait-ImeWindow([int]$TimeoutMs = 3000) {
    return Wait-Until {
        $windows = @(Get-ImeWindows)
        if ($windows.Count -gt 0) { $windows[0] } else { $null }
    } -TimeoutMs $TimeoutMs -Label 'Microsoft Pinyin candidate window'
}

function Wait-NoImeWindow([int]$TimeoutMs = 3000) {
    return Wait-Until {
        @(Get-ImeWindows).Count -eq 0
    } -TimeoutMs $TimeoutMs -Label 'candidate window to close'
}

function Clear-Text([IntPtr]$hwnd, [string]$name) {
    Focus-Control $hwnd $name
    Send-Escape
    Start-Sleep -Milliseconds 120
    Send-CtrlA
    Send-Backspace
    Wait-Until {
        (Get-EditValue $hwnd $name) -eq ''
    } -TimeoutMs 2500 -Label "[$name] to become empty"
}

function Start-Composition([IntPtr]$hwnd, [string]$name, [string]$pinyin) {
    Focus-Control $hwnd $name
    Send-Escape
    Start-Sleep -Milliseconds 100
    foreach ($ch in $pinyin.ToCharArray()) {
        Send-Letter $ch
    }
    $candidate = Wait-ImeWindow 3000
    $target = @([Y901Win32Ime]::Windows() | Where-Object {
            $_.Hwnd -eq $hwnd.ToInt64()
        }) | Select-Object -First 1
    $foreground = [Y901Win32Ime]::GetForegroundWindow() -eq $hwnd
    $bound = $target -and
        $candidate.ProcessId -eq $target.ProcessId -and
        $candidate.ThreadId -eq $target.ThreadId
    Log "candidate identity hwnd=$($candidate.Hwnd) pid=$($candidate.ProcessId) process=[$($candidate.ProcessName)] thread=$($candidate.ThreadId) owner=$($candidate.OwnerHwnd) targetPid=$($target.ProcessId) targetThread=$($target.ThreadId) targetForeground=$foreground boundToTarget=$bound"
    if (-not $bound) {
        throw "candidate window is not owned by the target process/thread: candidatePid=$($candidate.ProcessId) candidateThread=$($candidate.ThreadId) targetPid=$($target.ProcessId) targetThread=$($target.ThreadId)"
    }
    if (-not $foreground) {
        throw 'candidate window appeared while the target window was not foreground'
    }
    return $candidate
}

function Commit-And-Wait([IntPtr]$hwnd, [string]$name, [string]$expected, [int]$TimeoutMs = 3500) {
    Send-Space
    Wait-Until {
        (Get-EditValue $hwnd $name) -eq $expected
    } -TimeoutMs $TimeoutMs -Label "committed text [$expected]"
}

function Invoke-Activation([string]$action) {
    switch ($action) {
        'shift' { Send-ShiftTap }
        'win-space' { Send-WinSpace }
        'ctrl-space' { Send-CtrlSpace }
        default { throw "unknown IME activation action: $action" }
    }
}

function Find-PinyinActivation([IntPtr]$hwnd) {
    $attempts = @(
        @{ Label = 'current'; Action = '' },
        @{ Label = 'shift'; Action = 'shift' },
        @{ Label = 'win-space'; Action = 'win-space' },
        @{ Label = 'shift-2'; Action = 'shift' },
        @{ Label = 'win-space-2'; Action = 'win-space' },
        @{ Label = 'ctrl-space'; Action = 'ctrl-space' }
    )
    $performed = @()
    foreach ($attempt in $attempts) {
        if ($attempt.Action) {
            Invoke-Activation $attempt.Action
            $performed += $attempt.Action
            Start-Sleep -Milliseconds 350
        }
        Log "Pinyin activation attempt [$($attempt.Label)] steps=[$($performed -join ',')]"
        try {
            Clear-Text $hwnd '备注'
            Start-Composition $hwnd '备注' 'nihao' | Out-Null
            Send-Space
            Wait-Until {
                (Get-EditValue $hwnd '备注') -eq '你好'
            } -TimeoutMs 2500 -Label 'Microsoft Pinyin to commit 你好'
            return [pscustomobject]@{
                Label = $attempt.Label
                Steps = @($performed)
            }
        } catch {
            Log "activation attempt [$($attempt.Label)] did not commit 你好: $($_.Exception.Message)"
            try { Send-Escape } catch {}
            try { Clear-Text $hwnd '备注' } catch {}
        }
    }
    throw 'Microsoft Pinyin could not be activated for the test target'
}

function Union-Rect($a, $b) {
    return [pscustomobject]@{
        Left = [Math]::Min($a.Left, $b.Left)
        Top = [Math]::Min($a.Top, $b.Top)
        Right = [Math]::Max($a.Right, $b.Right)
        Bottom = [Math]::Max($a.Bottom, $b.Bottom)
    }
}

function Capture-Rect($rect, [string]$path, [string]$label) {
    $screen = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $left = [Math]::Max($rect.Left, $screen.Left)
    $top = [Math]::Max($rect.Top, $screen.Top)
    $right = [Math]::Min($rect.Right, $screen.Right)
    $bottom = [Math]::Min($rect.Bottom, $screen.Bottom)
    $width = $right - $left
    $height = $bottom - $top
    if ($width -le 0 -or $height -le 0) {
        throw "capture rect is empty for $label"
    }
    $bitmap = [System.Drawing.Bitmap]::new($width, $height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen($left, $top, 0, 0, $bitmap.Size)
        $bitmap.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $graphics.Dispose()
        $bitmap.Dispose()
    }
    $size = (Get-Item -LiteralPath $path).Length
    $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
    Log "captured $label ($width x $height, $size bytes, sha256=$hash)"
    return [pscustomobject]@{
        path   = $path
        bytes  = $size
        width  = $width
        height = $height
        sha256 = $hash
    }
}

function Distance-Between-Centers($a, $b) {
    $ax = ($a.Left + $a.Right) / 2.0
    $ay = ($a.Top + $a.Bottom) / 2.0
    $bx = ($b.Left + $b.Right) / 2.0
    $by = ($b.Top + $b.Bottom) / 2.0
    return [Math]::Sqrt([Math]::Pow($ax - $bx, 2) + [Math]::Pow($ay - $by, 2))
}

$pinyinClsid = '{E7EA138E-69F8-11D7-A6EA-00065B844310}'
$tipRegistry = "HKLM:\SOFTWARE\Microsoft\CTF\TIP\$pinyinClsid"
if (-not (Test-Path -LiteralPath $tipRegistry)) {
    Skip-ImeEnvironment -Reason 'Microsoft Pinyin TIP is not installed'
}
$languageList = Get-WinUserLanguageList -ErrorAction SilentlyContinue
$tips = @($languageList | ForEach-Object { $_.InputMethodTips } | Where-Object { $_ })
$pinyinTip = @($tips | Where-Object { $_ -match [regex]::Escape($pinyinClsid) })
if ($pinyinTip.Count -eq 0) {
    Skip-ImeEnvironment -Reason 'Microsoft Pinyin input tip is not enabled'
}
$chsIme = 'C:\Windows\System32\InputMethod\CHS\ChsIME.exe'
$imeVersion = if (Test-Path -LiteralPath $chsIme) {
    (Get-Item -LiteralPath $chsIme).VersionInfo.FileVersion
} else {
    'unknown'
}
$windowsVersion = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$osLabel = "$($windowsVersion.ProductName) $($windowsVersion.DisplayVersion) build $($windowsVersion.CurrentBuild).$($windowsVersion.UBR)"

Log "OS: $osLabel"
Log "Microsoft Pinyin CLSID: $pinyinClsid version: $imeVersion"
Log "Input method tips: $($tips -join '; ')"

if (-not $NoBuild) {
    Log 'building ime_acceptance with a11y feature...'
    $previousEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $build = & cargo build -p y901-shell --features a11y --example ime_acceptance --locked --offline 2>&1 | Out-String
    $buildCode = $LASTEXITCODE
    $ErrorActionPreference = $previousEap
    if ($buildCode -ne 0) {
        Log $build
        throw 'cargo build failed'
    }
}
$exe = Join-Path $root 'target\debug\examples\ime_acceptance.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw "missing $exe" }
$executablePath = [System.IO.Path]::GetFullPath($exe)
$executableHash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
Log "HEAD=$currentHead"
Log "WORKTREE_DIRTY=$currentDirty"
Log "SCRIPT_SHA256=$scriptHash"
Log "EXECUTABLE_SHA256=$executableHash"

$previousForeground = [Y901Win32Ime]::GetForegroundWindow()
$process = $null
$exitCode = 1
$checks = [ordered]@{}
$values = [ordered]@{}
$candidateInfo = $null
$screenshots = [ordered]@{}
$activation = $null
$script:TargetProcessId = 0
$script:TargetThreadId = 0

try {
    $stderrPath = Join-Path $outputPath 'ime-acceptance.stderr.log'
    Remove-Item -LiteralPath $stderrPath -Force -ErrorAction SilentlyContinue
    $process = Start-Process -FilePath $exe -PassThru -RedirectStandardError $stderrPath
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSec)
    while ([DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 200
        $process.Refresh()
        if ($process.MainWindowHandle -ne 0) { break }
    }
    if ($process.MainWindowHandle -eq 0) {
        throw "ime_acceptance did not create a main window within ${TimeoutSec}s"
    }
    $appWindows = @([Y901Win32Ime]::Windows() | Where-Object { $_.ProcessId -eq $process.Id })
    foreach ($window in $appWindows) {
        Log "process window: hwnd=$($window.Hwnd) class=[$($window.ClassName)] title=[$($window.Title)]"
    }
    $main = $appWindows | Where-Object { $_.Title -eq 'Y901 IME 双文本框验收' } | Select-Object -First 1
    if (-not $main) {
        $main = $appWindows | Sort-Object { ($_.Right - $_.Left) * ($_.Bottom - $_.Top) } -Descending | Select-Object -First 1
    }
    if (-not $main) { throw 'ime_acceptance has no visible top-level window' }
    Log "app window rect=($($main.Left),$($main.Top),$($main.Right),$($main.Bottom)) class=[$($main.ClassName)]"
    $hwnd = [IntPtr]$main.Hwnd
    $script:TargetProcessId = [int]$main.ProcessId
    $script:TargetThreadId = [uint32]$main.ThreadId
    $foreground = $false
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        if ([Y901Win32Ime]::Activate($hwnd)) {
            $foreground = $true
            break
        }
        Start-Sleep -Milliseconds 100
    }
    if (-not $foreground) {
        throw 'could not bring ime_acceptance to the foreground'
    }
    Start-Sleep -Milliseconds 500
    Log "target window hwnd=$($hwnd.ToInt64()) pid=$($script:TargetProcessId) thread=$($script:TargetThreadId) title=[$((Get-Window $hwnd).Current.Name)]"
    $dpi = [Y901Win32Ime]::GetDpiForWindow($hwnd)
    Log "target DPI=$dpi scale=$([Math]::Round($dpi / 96.0, 2))"

    $editA = Find-Edit $hwnd '备注'
    $editB = Find-Edit $hwnd '补充备注'
    Log "found UIA edits: 备注=[$($editA.Current.ControlType.ProgrammaticName)] 补充备注=[$($editB.Current.ControlType.ProgrammaticName)]"
    $rectA = Get-ControlRect $editA
    $rectB = Get-ControlRect $editB
    Log "rect 备注=($($rectA.Left),$($rectA.Top),$($rectA.Right),$($rectA.Bottom)) 补充备注=($($rectB.Left),$($rectB.Top),$($rectB.Right),$($rectB.Bottom))"

    $activation = Find-PinyinActivation $hwnd
    Log "Pinyin activation succeeded via [$($activation.Label)] steps=[$($activation.Steps -join ',')]"

    Clear-Text $hwnd '备注'
    $candidate = Start-Composition $hwnd '备注' 'nihao'
    $rectCandidate = [Y901Win32Ime]::Rect([IntPtr]$candidate.Hwnd)
    $preeditValue = Get-EditValue $hwnd '备注'
    $preeditDistance = Distance-Between-Centers $rectCandidate $rectA
    Log "preedit value=[$preeditValue] candidate class=[$($candidate.ClassName)] rect=($($rectCandidate.Left),$($rectCandidate.Top),$($rectCandidate.Right),$($rectCandidate.Bottom)) distance=$([Math]::Round($preeditDistance, 1))"
    if ($preeditValue -ne '') {
        throw "preedit leaked into UIA value: [$preeditValue]"
    }
    if ($preeditDistance -gt 420) {
        throw "candidate window is too far from 备注: $([Math]::Round($preeditDistance, 1))px"
    }
    $preeditShotRect = Union-Rect ([Y901Win32Ime]::Rect($hwnd)) $rectCandidate
    $preeditShot = Capture-Rect $preeditShotRect (Join-Path $outputPath 'win32-ime-preedit.png') 'preedit + candidate'
    $screenshots['preedit'] = $preeditShot
    $screenshots['preeditBytes'] = $preeditShot.bytes
    $checks['candidateVisible'] = $true
    $checks['candidateBoundToTarget'] = $true
    $checks['candidateNearInput'] = $true
    $checks['preeditNotCommitted'] = $true

    Focus-Control $hwnd '补充备注'
    Wait-NoImeWindow 3000 | Out-Null
    $afterSwitch = Get-EditValue $hwnd '备注'
    $afterSwitchB = Get-EditValue $hwnd '补充备注'
    $focusedB = Get-FocusedName
    Log "after focus switch: focused=[$focusedB] 备注=[$afterSwitch] 补充备注=[$afterSwitchB] candidateWindows=$(@(Get-ImeWindows).Count)"
    if ($focusedB -ne '补充备注') { throw "focus did not move to 补充备注, got [$focusedB]" }
    if ($afterSwitch -ne '') { throw "preedit leaked into 备注 after switching to B: [$afterSwitch]" }
    if ($afterSwitchB -ne '') { throw "stale preedit leaked into TextInput B: [$afterSwitchB]" }
    $checks['focusSwitchClearedPreedit'] = $true
    $values['afterSwitch'] = $afterSwitch
    $values['afterSwitchB'] = $afterSwitchB

    Focus-Control $hwnd '备注'
    Wait-NoImeWindow 2000 | Out-Null
    $afterReturn = Get-EditValue $hwnd '备注'
    $afterReturnB = Get-EditValue $hwnd '补充备注'
    $focusedA = Get-FocusedName
    Log "after returning to A: focused=[$focusedA] 备注=[$afterReturn] 补充备注=[$afterReturnB] candidateWindows=$(@(Get-ImeWindows).Count)"
    if ($focusedA -ne '备注') { throw "focus did not return to 备注, got [$focusedA]" }
    if ($afterReturn -ne '') { throw "stale preedit leaked after returning to A: [$afterReturn]" }
    if ($afterReturnB -ne '') { throw "TextInput B changed after returning to A: [$afterReturnB]" }
    $checks['focusRoundTripClean'] = $true
    $values['afterReturn'] = $afterReturn
    $values['afterReturnB'] = $afterReturnB

    Start-Composition $hwnd '备注' 'shijie' | Out-Null
    Commit-And-Wait $hwnd '备注' '世界'
    Log "committed 世界 after A->B->A"
    $checks['compositionAfterRoundTrip'] = $true
    $values['afterRoundTrip'] = Get-EditValue $hwnd '备注'
    Send-Escape
    Wait-NoImeWindow 2000 | Out-Null

    Clear-Text $hwnd '备注'
    $candidateR1 = Start-Composition $hwnd '备注' 'ni'
    $rectR1 = [Y901Win32Ime]::Rect([IntPtr]$candidateR1.Hwnd)
    Send-Escape
    Wait-NoImeWindow 2000 | Out-Null
    Clear-Text $hwnd '备注'

    Start-Composition $hwnd '备注' 'nihao' | Out-Null
    Commit-And-Wait $hwnd '备注' '你好'
    Send-Escape
    Wait-NoImeWindow 2000 | Out-Null
    $candidateR2 = Start-Composition $hwnd '备注' 'shi'
    $rectR2 = [Y901Win32Ime]::Rect([IntPtr]$candidateR2.Hwnd)
    $deltaX = $rectR2.Left - $rectR1.Left
    Log "candidate follow: r1=($($rectR1.Left),$($rectR1.Top)) r2=($($rectR2.Left),$($rectR2.Top)) deltaX=$deltaX"
    if ($deltaX -lt 8) {
        throw "candidate window did not follow the caret (deltaX=$deltaX)"
    }
    $checks['candidateFollowsCaret'] = $true
    $candidateInfo = [ordered]@{
        className = $candidateR1.ClassName
        processId = $candidateR1.ProcessId
        processName = $candidateR1.ProcessName
        threadId = $candidateR1.ThreadId
        ownerHwnd = $candidateR1.OwnerHwnd
        targetProcessId = $script:TargetProcessId
        targetThreadId = $script:TargetThreadId
        boundToTarget =
            $candidateR1.ProcessId -eq $script:TargetProcessId -and
            $candidateR1.ThreadId -eq $script:TargetThreadId
        initial = [ordered]@{ left = $rectR1.Left; top = $rectR1.Top; right = $rectR1.Right; bottom = $rectR1.Bottom }
        moved = [ordered]@{ left = $rectR2.Left; top = $rectR2.Top; right = $rectR2.Right; bottom = $rectR2.Bottom }
        deltaX = $deltaX
    }
    if (-not $candidateInfo.boundToTarget) {
        throw 'candidate result is not bound to the target process/thread'
    }
    Send-Escape
    Wait-NoImeWindow 2000 | Out-Null
    $committedShot = Capture-Rect ([Y901Win32Ime]::Rect($hwnd)) (Join-Path $outputPath 'win32-ime-committed.png') 'committed text'
    $screenshots['committed'] = $committedShot
    $screenshots['committedBytes'] = $committedShot.bytes

    Clear-Text $hwnd '备注'
    Send-CtrlA
    Start-Composition $hwnd '备注' 'nihao' | Out-Null
    Commit-And-Wait $hwnd '备注' '你好'
    Log "Ctrl+A replacement produced 你好"
    $checks['selectAllReplacement'] = $true

    Send-Backspace
    Wait-Until {
        (Get-EditValue $hwnd '备注') -eq '你'
    } -TimeoutMs 2500 -Label 'Backspace to delete one committed character'
    Log "Backspace deleted one committed character"
    $checks['backspaceSingleCommit'] = $true
    $values['final'] = Get-EditValue $hwnd '备注'

    Clear-Text $hwnd '备注'
    $exitCode = 0
} catch {
    $message = $_.Exception.Message
    Log "FAIL: $message"
    $failure = [ordered]@{
        mode = 'win32-ime-acceptance'
        timestampUtc = [DateTime]::UtcNow.ToString('o')
        provenance = [ordered]@{
            head = $currentHead
            worktreeDirty = $currentDirty
            scriptSha256 = $scriptHash
            executableSha256 = $executableHash
            scriptPath = $scriptPath
            executablePath = $executablePath
        }
        os = $osLabel
        ime = [ordered]@{ name = 'Microsoft Pinyin'; clsid = $pinyinClsid; version = $imeVersion }
        activation = $activation
        checks = $checks
        values = $values
        screenshots = $screenshots
        error = $message
    }
    [System.IO.File]::WriteAllText(
        $failurePath,
        ($failure | ConvertTo-Json -Depth 8) + [Environment]::NewLine,
        ([System.Text.UTF8Encoding]::new($false))
    )
    $exitCode = 1
} finally {
    if ($process -and -not $KeepWindow) {
        if (-not $process.HasExited) {
            $process.Kill()
            $process.WaitForExit(3000) | Out-Null
        }
    }
    if ($previousForeground -ne [IntPtr]::Zero) {
        [void][Y901Win32Ime]::SetForegroundWindow($previousForeground)
    }
}

if ($exitCode -eq 0) {
    $result = [ordered]@{
        mode = 'win32-ime-acceptance'
        timestampUtc = [DateTime]::UtcNow.ToString('o')
        provenance = [ordered]@{
            head = $currentHead
            worktreeDirty = $currentDirty
            scriptSha256 = $scriptHash
            executableSha256 = $executableHash
            scriptPath = $scriptPath
            executablePath = $executablePath
            generatedAtUtc = [DateTime]::UtcNow.ToString('o')
        }
        os = $osLabel
        sessionId = (Get-Process -Id $PID).SessionId
        dpi = $dpi
        ime = [ordered]@{
            name = 'Microsoft Pinyin'
            clsid = $pinyinClsid
            version = $imeVersion
            tips = $tips
        }
        activation = $activation
        checks = $checks
        values = $values
        candidate = $candidateInfo
        screenshots = $screenshots
    }
    [System.IO.File]::WriteAllText(
        $resultPath,
        ($result | ConvertTo-Json -Depth 8) + [Environment]::NewLine,
        ([System.Text.UTF8Encoding]::new($false))
    )
    Log 'PASS: real Microsoft Pinyin candidate, preedit clearing, focus round-trip, select-all and backspace'
    [System.IO.File]::AppendAllText(
        $logPath,
        'WIN32_IME_SMOKE_OK' + [Environment]::NewLine,
        ([System.Text.UTF8Encoding]::new($false))
    )
    Write-Host 'WIN32_IME_SMOKE_OK'
}

exit $exitCode
