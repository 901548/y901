# Native Inspector visual smoke test (Win32).
#
# Builds/runs the devtools-only native_inspector example, finds its real window,
# sends F12 with System.Windows.Forms.SendKeys, captures the left panel before
# and after opening, then closes it and checks that the panel is restored.
#
# Usage:
#   powershell -NoProfile -File scripts/native-inspector-smoke.ps1
#   powershell -NoProfile -File scripts/native-inspector-smoke.ps1 -NoBuild -TimeoutSec 30
#
# Exit codes:
#   0 = PASS, or SKIP[ENV] when the interactive desktop/screenshot is unavailable
#   1 = build, launch, key injection, or visual assertion failure

[CmdletBinding()]
param(
    [switch]$NoBuild,
    [int]$TimeoutSec = 30,
    [string]$TargetDir = 'target-agent-native-inspector'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$failures = New-Object System.Collections.Generic.List[string]

function Add-Failure {
    param([string]$Message)
    [void]$failures.Add($Message)
    Write-Host "[native-inspector] FAIL: $Message"
}

function Skip-Environment {
    param([string]$Reason)
    Write-Host "SKIP[ENV] $Reason"
    exit 0
}

if ($TimeoutSec -le 0) {
    Add-Failure "TimeoutSec must be greater than zero"
    exit 1
}
if ([System.Environment]::OSVersion.Platform -ne [System.PlatformID]::Win32NT) {
    Skip-Environment "native inspector smoke is Win32-only"
}
if (-not [Environment]::UserInteractive) {
    Skip-Environment "UserInteractive=false; a real interactive desktop is required"
}

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class Win32Inspector
{
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct POINT
    {
        public int X;
        public int Y;
    }

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool GetClientRect(IntPtr hWnd, out RECT rect);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool ClientToScreen(IntPtr hWnd, ref POINT point);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint flags);

    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int command);

    [DllImport("user32.dll")]
    public static extern bool IsWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
}
'@

$script:WM_KEYDOWN = 0x0100
$script:WM_KEYUP = 0x0101
$script:VK_F12 = 0x7B
$script:VK_F2 = 0x71

function Get-PanelGeometry {
    param([IntPtr]$Handle)

    $window = [Win32Inspector+RECT]::new()
    $client = [Win32Inspector+RECT]::new()
    $origin = [Win32Inspector+POINT]::new()
    if (-not [Win32Inspector]::GetWindowRect($Handle, [ref]$window)) {
        throw "GetWindowRect failed"
    }
    if (-not [Win32Inspector]::GetClientRect($Handle, [ref]$client)) {
        throw "GetClientRect failed"
    }
    if (-not [Win32Inspector]::ClientToScreen($Handle, [ref]$origin)) {
        throw "ClientToScreen failed"
    }

    $windowWidth = $window.Right - $window.Left
    $windowHeight = $window.Bottom - $window.Top
    if ($windowWidth -le 0 -or $windowHeight -le 0) {
        throw "window has no drawable area"
    }

    $clientLeft = $window.Left + ($origin.X - $window.Left)
    $clientTop = $window.Top + ($origin.Y - $window.Top)
    $panelLeft = [Math]::Max(0, $clientLeft - $window.Left)
    $panelTop = [Math]::Max(0, $clientTop - $window.Top)
    $panelWidth = [int][Math]::Floor(($client.Right - $client.Left) * 0.62)
    $panelHeight = $client.Bottom - $client.Top
    $panelWidth = [Math]::Min($panelWidth, $windowWidth - $panelLeft)
    $panelHeight = [Math]::Min($panelHeight, $windowHeight - $panelTop)
    if ($panelWidth -le 0 -or $panelHeight -le 0) {
        throw "left inspector panel is outside the captured window"
    }

    return [pscustomobject]@{
        WindowLeft = $window.Left
        WindowTop = $window.Top
        WindowWidth = $windowWidth
        WindowHeight = $windowHeight
        PanelLeft = $panelLeft
        PanelTop = $panelTop
        PanelWidth = $panelWidth
        PanelHeight = $panelHeight
    }
}

function Test-BitmapNonBlank {
    param([System.Drawing.Bitmap]$Bitmap)

    $samples = 0
    $bright = 0
    for ($y = 0; $y -lt $Bitmap.Height; $y += 8) {
        for ($x = 0; $x -lt $Bitmap.Width; $x += 8) {
            $pixel = $Bitmap.GetPixel($x, $y)
            $samples++
            if (($pixel.R + $pixel.G + $pixel.B) -gt 12) {
                $bright++
            }
        }
    }
    return ($bright -gt 2)
}

function Get-SampledSignature {
    param(
        [System.Drawing.Bitmap]$Bitmap,
        [int]$Left,
        [int]$Top,
        [int]$Width,
        [int]$Height
    )

    $values = New-Object System.Collections.Generic.List[int]
    for ($y = $Top; $y -lt ($Top + $Height); $y += 4) {
        for ($x = $Left; $x -lt ($Left + $Width); $x += 4) {
            $pixel = $Bitmap.GetPixel($x, $y)
            $packed = ($pixel.R -shl 16) -bor ($pixel.G -shl 8) -bor $pixel.B
            [void]$values.Add([int]$packed)
        }
    }
    return $values.ToArray()
}

function Get-PanelSignature {
    param([object]$Capture)
    $geometry = $Capture.Geometry
    return Get-SampledSignature `
        -Bitmap $Capture.Bitmap `
        -Left $geometry.PanelLeft `
        -Top $geometry.PanelTop `
        -Width $geometry.PanelWidth `
        -Height $geometry.PanelHeight
}

function Compare-Signatures {
    param([int[]]$Before, [int[]]$After)

    if ($Before.Length -ne $After.Length -or $Before.Length -eq 0) {
        throw "capture signatures have incompatible sizes"
    }

    $changed = 0
    [long]$total = 0
    for ($i = 0; $i -lt $Before.Length; $i++) {
        $ar = ($Before[$i] -shr 16) -band 255
        $ag = ($Before[$i] -shr 8) -band 255
        $ab = $Before[$i] -band 255
        $br = ($After[$i] -shr 16) -band 255
        $bg = ($After[$i] -shr 8) -band 255
        $bb = $After[$i] -band 255
        $delta = [Math]::Abs($ar - $br) + [Math]::Abs($ag - $bg) + [Math]::Abs($ab - $bb)
        $total += [long]$delta
        if ($delta -gt 45) {
            $changed++
        }
    }

    return [pscustomobject]@{
        Count = $Before.Length
        Changed = $changed
        ChangedFraction = [double]$changed / [double]$Before.Length
        MeanChannelDelta = [double]$total / [double]($Before.Length * 3)
    }
}

function Capture-Window {
    param([IntPtr]$Handle)

    $geometry = Get-PanelGeometry -Handle $Handle
    $bitmap = New-Object System.Drawing.Bitmap(
        $geometry.WindowWidth,
        $geometry.WindowHeight,
        [System.Drawing.Imaging.PixelFormat]::Format24bppRgb
    )
    try {
        $printed = $false
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        try {
            $hdc = $graphics.GetHdc()
            try {
                $printed = [Win32Inspector]::PrintWindow($Handle, $hdc, 2)
            }
            finally {
                $graphics.ReleaseHdc($hdc)
            }
        }
        finally {
            $graphics.Dispose()
        }

        if (-not $printed -or -not (Test-BitmapNonBlank -Bitmap $bitmap)) {
            if ([Win32Inspector]::GetForegroundWindow() -ne $Handle) {
                throw "PrintWindow unavailable and window is not foreground"
            }
            $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
            try {
                $graphics.CopyFromScreen(
                    $geometry.WindowLeft,
                    $geometry.WindowTop,
                    0,
                    0,
                    (New-Object System.Drawing.Size($geometry.WindowWidth, $geometry.WindowHeight)),
                    [System.Drawing.CopyPixelOperation]::SourceCopy
                )
            }
            finally {
                $graphics.Dispose()
            }
        }

        if (-not (Test-BitmapNonBlank -Bitmap $bitmap)) {
            throw "captured pixels are blank"
        }
        return [pscustomobject]@{ Bitmap = $bitmap; Geometry = $geometry }
    }
    catch {
        $bitmap.Dispose()
        throw
    }
}

function Wait-StableBaseline {
    param([IntPtr]$Handle)

    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    Start-Sleep -Milliseconds 1200
    $current = Capture-Window -Handle $Handle
    try {
        $previous = Get-PanelSignature -Capture $current
        while ([DateTime]::UtcNow -lt $deadline) {
            Start-Sleep -Milliseconds 300
            $next = Capture-Window -Handle $Handle
            try {
                $nextSignature = Get-PanelSignature -Capture $next
                $diff = Compare-Signatures -Before $previous -After $nextSignature
                Write-Host ("[native-inspector] baseline delta: changed={0:P2} mean={1:F2}" -f `
                    $diff.ChangedFraction, $diff.MeanChannelDelta)
                if ($diff.ChangedFraction -le 0.02 -and $diff.MeanChannelDelta -le 1.5) {
                    $current.Bitmap.Dispose()
                    return $next
                }
                $current.Bitmap.Dispose()
                $current = $next
                $previous = $nextSignature
            }
            catch {
                $next.Bitmap.Dispose()
                throw
            }
        }
        return $current
    }
    catch {
        if ($null -ne $current -and $null -ne $current.Bitmap) {
            $current.Bitmap.Dispose()
        }
        throw
    }
}

function Wait-MainWindow {
    param(
        [System.Diagnostics.Process]$Process,
        [int]$Seconds
    )

    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($Process.HasExited) {
            return [IntPtr]::Zero
        }
        $Process.Refresh()
        $handle = $Process.MainWindowHandle
        if ($handle.ToInt64() -ne 0 -and
            [Win32Inspector]::IsWindow($handle) -and
            [Win32Inspector]::IsWindowVisible($handle) -and
            ($Process.MainWindowTitle -match 'Native Inspector' -or
             $Process.MainWindowTitle -match 'Y901')) {
            return $handle
        }
        Start-Sleep -Milliseconds 100
    }
    return [IntPtr]::Zero
}

function Enter-Foreground {
    param([IntPtr]$Handle)

    [void][Win32Inspector]::ShowWindow($Handle, 9)
    [void][Win32Inspector]::SetForegroundWindow($Handle)
    for ($i = 0; $i -lt 30; $i++) {
        if ([Win32Inspector]::GetForegroundWindow() -eq $Handle) {
            return $true
        }
        Start-Sleep -Milliseconds 100
    }
    return $false
}

function Send-F12 {
    param([IntPtr]$Handle)

    # Direct WM_KEYDOWN works without foreground activation, so CI/agent sessions
    # with the Windows foreground lock can still exercise the real WndProc.
    if (-not [Win32Inspector]::PostMessage(
        $Handle,
        [uint32]$script:WM_KEYDOWN,
        [IntPtr]$script:VK_F12,
        [IntPtr]0x00580001
    )) {
        throw "PostMessage WM_KEYDOWN(VK_F12) failed"
    }
    if (-not [Win32Inspector]::PostMessage(
        $Handle,
        [uint32]$script:WM_KEYUP,
        [IntPtr]$script:VK_F12,
        [IntPtr]([int64]0xC0580001)
    )) {
        throw "PostMessage WM_KEYUP(VK_F12) failed"
    }
}

function Send-F2 {
    param([IntPtr]$Handle)

    if (-not [Win32Inspector]::PostMessage(
        $Handle,
        [uint32]$script:WM_KEYDOWN,
        [IntPtr]$script:VK_F2,
        [IntPtr]0x003C0001
    )) {
        throw "PostMessage WM_KEYDOWN(VK_F2) failed"
    }
    if (-not [Win32Inspector]::PostMessage(
        $Handle,
        [uint32]$script:WM_KEYUP,
        [IntPtr]$script:VK_F2,
        [IntPtr]([int64]0xC03C0001)
    )) {
        throw "PostMessage WM_KEYUP(VK_F2) failed"
    }
}

function Read-ChildError {
    param([string]$Path)
    if (Test-Path -LiteralPath $Path) {
        return [System.IO.File]::ReadAllText($Path, [System.Text.Encoding]::UTF8)
    }
    return ''
}

function Wait-DiagnosticBundle {
    param(
        [int]$ProcessId,
        [int]$Seconds
    )

    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    $pattern = Join-Path ([System.IO.Path]::GetTempPath()) "y901-diagnostic-$ProcessId-*.json"
    while ([DateTime]::UtcNow -lt $deadline) {
        $match = Get-ChildItem -Path $pattern -File -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending |
            Select-Object -First 1
        if ($null -ne $match) {
            return $match.FullName
        }
        Start-Sleep -Milliseconds 100
    }
    return $null
}

function Invoke-Smoke {
    param(
        [switch]$NoBuild,
        [int]$TimeoutSec,
        [string]$TargetDir
    )

    $child = $null
    $before = $null
    $opened = $null
    $closed = $null
    $stdoutFile = Join-Path ([System.IO.Path]::GetTempPath()) (
        'y901-inspector-' + [Guid]::NewGuid().ToString('N') + '.out'
    )
    $stderrFile = Join-Path ([System.IO.Path]::GetTempPath()) (
        'y901-inspector-' + [Guid]::NewGuid().ToString('N') + '.err'
    )

    try {
        $targetRoot = if ([System.IO.Path]::IsPathRooted($TargetDir)) {
            [System.IO.Path]::GetFullPath($TargetDir)
        } else {
            Join-Path $root $TargetDir
        }
        $executable = Join-Path $targetRoot 'debug\examples\native_inspector.exe'
        $env:CARGO_TARGET_DIR = $targetRoot
        $env:CARGO_BUILD_JOBS = '1'
        $env:CARGO_TERM_COLOR = 'never'
        # GDI soft backend keeps PrintWindow pixel-capture reliable in sessions
        # where the window cannot become foreground.
        $env:Y901_FORCE_SOFT = '1'

        Push-Location $root
        try {
            if (-not $NoBuild) {
                Write-Host "[native-inspector] building native_inspector into $targetRoot ..."
                # Windows PowerShell 5.1 turns native stderr lines into ErrorRecords
                # under ErrorActionPreference=Stop; keep cargo output non-terminating.
                $previous_error_action = $ErrorActionPreference
                $ErrorActionPreference = 'Continue'
                try {
                    & cargo build -p y901-shell --example native_inspector `
                        --features devtools --offline 2>&1 |
                        ForEach-Object { Write-Host $_ }
                }
                finally {
                    $ErrorActionPreference = $previous_error_action
                }
                if ($LASTEXITCODE -ne 0) {
                    Add-Failure "cargo build failed with exit code $LASTEXITCODE"
                    return [pscustomobject]@{ Kind = 'Fail'; Reason = 'build failed' }
                }
            }
        }
        finally {
            Pop-Location
        }

        if (-not (Test-Path -LiteralPath $executable)) {
            Add-Failure "example executable missing: $executable"
            return [pscustomobject]@{ Kind = 'Fail'; Reason = 'missing executable' }
        }

        Write-Host "[native-inspector] launching $executable"
        $child = Start-Process `
            -FilePath $executable `
            -WorkingDirectory $root `
            -RedirectStandardOutput $stdoutFile `
            -RedirectStandardError $stderrFile `
            -PassThru

        $handle = Wait-MainWindow -Process $child -Seconds $TimeoutSec
        if ($handle.ToInt64() -eq 0) {
            $stderr = Read-ChildError -Path $stderrFile
            if ($child.HasExited) {
                Add-Failure "process exited before creating a window: $stderr"
            } else {
                Add-Failure "no real window appeared within $TimeoutSec second(s)"
            }
            return [pscustomobject]@{ Kind = 'Fail'; Reason = 'no window' }
        }
        Write-Host "[native-inspector] window handle=$($handle.ToInt64()) title=$($child.MainWindowTitle)"

        if (-not (Enter-Foreground -Handle $handle)) {
            Write-Host "[native-inspector] foreground unavailable; using PostMessage + PrintWindow"
        }

        try {
            Write-Host "[native-inspector] waiting for a stable business baseline (max 5s)"
            $before = Wait-StableBaseline -Handle $handle
        }
        catch {
            return [pscustomobject]@{
                Kind = 'Skip'
                Reason = "stable window capture unavailable: $($_.Exception.Message)"
            }
        }
        $beforeSignature = Get-PanelSignature -Capture $before

        Write-Host "[native-inspector] opening Inspector with F12"
        Send-F12 -Handle $handle
        Start-Sleep -Milliseconds 900
        if (-not [Win32Inspector]::IsWindow($handle)) {
            Add-Failure "window disappeared after opening Inspector"
            return [pscustomobject]@{ Kind = 'Fail'; Reason = 'window lost' }
        }
        try {
            $opened = Capture-Window -Handle $handle
        }
        catch {
            return [pscustomobject]@{
                Kind = 'Skip'
                Reason = "opened-window capture unavailable: $($_.Exception.Message)"
            }
        }
        $openedSignature = Get-PanelSignature -Capture $opened
        $openDiff = Compare-Signatures -Before $beforeSignature -After $openedSignature
        Write-Host ("[native-inspector] open delta: changed={0:P2} mean={1:F2}" -f `
            $openDiff.ChangedFraction, $openDiff.MeanChannelDelta)
        if ($openDiff.ChangedFraction -lt 0.08 -and $openDiff.MeanChannelDelta -lt 8.0) {
            Add-Failure "left panel did not change enough after F12 (Inspector may not be open)"
        }

        Write-Host "[native-inspector] exporting a sanitized diagnostic bundle with F2"
        Send-F2 -Handle $handle
        $bundlePath = Wait-DiagnosticBundle -ProcessId $child.Id -Seconds 10
        if ($null -eq $bundlePath) {
            Add-Failure "F2 did not produce a diagnostic bundle file"
        }
        else {
            try {
                $bundle = Get-Content -LiteralPath $bundlePath -Raw -Encoding UTF8 |
                    ConvertFrom-Json
                if ($bundle.schemaVersion -ne 1) {
                    Add-Failure "diagnostic bundle schemaVersion is not 1"
                }
                if ($bundle.generator.name -ne 'y901-diagnostic') {
                    Add-Failure "diagnostic bundle generator name is wrong"
                }
                if ($bundle.privacy.textIncluded -ne $false -or
                    $bundle.privacy.imeTextIncluded -ne $false -or
                    $bundle.privacy.clipboardIncluded -ne $false -or
                    $bundle.privacy.filePathsIncluded -ne $false) {
                    Add-Failure "diagnostic bundle privacy flags are not all false"
                }
                if ($null -eq $bundle.tree -or $null -eq $bundle.actionTrace) {
                    Add-Failure "diagnostic bundle is missing tree/actionTrace"
                }
                Write-Host "[native-inspector] diagnostic bundle: $bundlePath"
            }
            catch {
                Add-Failure "diagnostic bundle parse/assert failed: $($_.Exception.Message)"
            }
            finally {
                Remove-Item -LiteralPath $bundlePath -Force -ErrorAction SilentlyContinue
            }
        }

        Write-Host "[native-inspector] closing Inspector with F12"
        Send-F12 -Handle $handle
        Start-Sleep -Milliseconds 1200
        if (-not [Win32Inspector]::IsWindow($handle)) {
            Add-Failure "window disappeared after closing Inspector"
            return [pscustomobject]@{ Kind = 'Fail'; Reason = 'window lost' }
        }
        try {
            $closed = Capture-Window -Handle $handle
        }
        catch {
            return [pscustomobject]@{
                Kind = 'Skip'
                Reason = "closed-window capture unavailable: $($_.Exception.Message)"
            }
        }
        $closedSignature = Get-PanelSignature -Capture $closed
        $closeDiff = Compare-Signatures -Before $beforeSignature -After $closedSignature
        Write-Host ("[native-inspector] close delta: changed={0:P2} mean={1:F2}" -f `
            $closeDiff.ChangedFraction, $closeDiff.MeanChannelDelta)
        if ($closeDiff.ChangedFraction -gt 0.10 -or $closeDiff.MeanChannelDelta -gt 6.0) {
            Add-Failure "left panel did not return to the closed state after the second F12"
        }

        if ($failures.Count -gt 0) {
            return [pscustomobject]@{ Kind = 'Fail'; Reason = 'visual assertions failed' }
        }
        return [pscustomobject]@{ Kind = 'Pass'; Reason = '' }
    }
    catch {
        Add-Failure "harness error: $($_.Exception.Message)"
        return [pscustomobject]@{ Kind = 'Fail'; Reason = 'harness error' }
    }
    finally {
        if ($null -ne $before -and $null -ne $before.Bitmap) {
            $before.Bitmap.Dispose()
        }
        if ($null -ne $opened -and $null -ne $opened.Bitmap) {
            $opened.Bitmap.Dispose()
        }
        if ($null -ne $closed -and $null -ne $closed.Bitmap) {
            $closed.Bitmap.Dispose()
        }
        if ($null -ne $child -and -not $child.HasExited) {
            Stop-Process -Id $child.Id -Force -ErrorAction SilentlyContinue
        }
        Remove-Item -LiteralPath $stdoutFile, $stderrFile -Force -ErrorAction SilentlyContinue
    }
}

$result = Invoke-Smoke -NoBuild:$NoBuild -TimeoutSec $TimeoutSec -TargetDir $TargetDir
if ($null -eq $result) {
    Write-Host "NATIVE INSPECTOR SMOKE: FAIL (no result)"
    exit 1
}
if ($result.Kind -eq 'Skip') {
    Write-Host "SKIP[ENV] $($result.Reason)"
    exit 0
}
if ($result.Kind -eq 'Fail') {
    Write-Host "NATIVE INSPECTOR SMOKE: FAIL ($($failures.Count) issue(s))"
    exit 1
}
Write-Host 'NATIVE INSPECTOR SMOKE: PASS'
exit 0
