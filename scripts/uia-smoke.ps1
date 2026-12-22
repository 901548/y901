param(
    [string]$TargetDir = '',
    [int]$TimeoutSeconds = 30,
    [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') {
    Write-Output '[uia-smoke] SKIP: Windows UI Automation is Windows only'
    exit 0
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$manifest = Join-Path $repoRoot 'Cargo.toml'
if (-not $TargetDir) {
    if ($env:CARGO_TARGET_DIR) {
        $TargetDir = $env:CARGO_TARGET_DIR
    } else {
        $TargetDir = Join-Path $repoRoot 'target'
    }
}
$TargetDir = [System.IO.Path]::GetFullPath($TargetDir)

if (-not $NoBuild) {
    $previousTarget = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = $TargetDir
    try {
        & cargo build --locked --manifest-path $manifest -p y901 --example a11y_smoke --features a11y
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        if ($null -eq $previousTarget) {
            Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
        } else {
            $env:CARGO_TARGET_DIR = $previousTarget
        }
    }
}

$exe = Join-Path $TargetDir 'debug\examples\a11y_smoke.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    throw "missing $exe; run without -NoBuild first"
}

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

function Find-WindowForProcess([int]$ProcessId, [int]$Attempts) {
    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $processCondition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty,
        $ProcessId
    )
    $windowType = [System.Windows.Automation.ControlType]::Window
    for ($attempt = 0; $attempt -lt $Attempts; $attempt++) {
        $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $processCondition)
        foreach ($candidate in $windows) {
            if ($candidate.Current.ControlType -eq $windowType) {
                return $candidate
            }
        }
        Start-Sleep -Milliseconds 200
    }
    return $null
}

function Find-DescendantByName($Window, [string]$Name) {
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::NameProperty,
        $Name
    )
    return $Window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Wait-ForName($Window, [string]$Name, $ControlType, [int]$Attempts) {
    for ($attempt = 0; $attempt -lt $Attempts; $attempt++) {
        $element = Find-DescendantByName -Window $Window -Name $Name
        if ($null -ne $element -and $element.Current.ControlType -eq $ControlType) {
            return $element
        }
        Start-Sleep -Milliseconds 150
    }
    return $null
}

$failure = $null
$process = $null
$previousSoft = $env:Y901_FORCE_SOFT
$previousLifetime = $env:Y901_A11Y_SMOKE_LIFETIME_MS
$env:Y901_FORCE_SOFT = '1'
$env:Y901_A11Y_SMOKE_LIFETIME_MS = '60000'

try {
    $process = Start-Process -FilePath $exe -PassThru
    $attempts = [Math]::Max(1, $TimeoutSeconds * 5)
    $window = Find-WindowForProcess -ProcessId $process.Id -Attempts $attempts
    if ($null -eq $window) {
        throw "UIA window for pid $($process.Id) did not appear within $TimeoutSeconds seconds"
    }
    if ($window.Current.Name -ne 'Y901 A11y Smoke') {
        throw "window name is '$($window.Current.Name)', expected 'Y901 A11y Smoke'"
    }
    Write-Output '[uia-smoke] window: Y901 A11y Smoke'

    $status = Wait-ForName -Window $window -Name 'Clicks: 0' -ControlType ([System.Windows.Automation.ControlType]::Text) -Attempts 30
    if ($null -eq $status) {
        throw 'initial status label `Clicks: 0` was not exposed as a Text element'
    }

    $button = Find-DescendantByName -Window $window -Name 'A11y Smoke Button'
    if ($null -eq $button -or $button.Current.ControlType -ne [System.Windows.Automation.ControlType]::Button) {
        throw 'button `A11y Smoke Button` was not exposed as a Button element'
    }
    $invoke = $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    if ($null -eq $invoke) {
        throw 'button does not expose InvokePattern'
    }
    $invoke.Invoke()
    $clicked = Wait-ForName -Window $window -Name 'Clicks: 1' -ControlType ([System.Windows.Automation.ControlType]::Text) -Attempts 40
    if ($null -eq $clicked) {
        throw 'InvokePattern did not update the status label to `Clicks: 1`'
    }
    Write-Output '[uia-smoke] button: InvokePattern updated `Clicks: 1`'

    $checkbox = Find-DescendantByName -Window $window -Name 'A11y Smoke Checkbox'
    if ($null -eq $checkbox -or $checkbox.Current.ControlType -ne [System.Windows.Automation.ControlType]::CheckBox) {
        throw 'checkbox `A11y Smoke Checkbox` was not exposed as a CheckBox element'
    }
    $toggle = $checkbox.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    if ($null -eq $toggle) {
        throw 'checkbox does not expose TogglePattern'
    }
    if ($toggle.Current.ToggleState -ne [System.Windows.Automation.ToggleState]::Off) {
        throw "checkbox initial state is $($toggle.Current.ToggleState), expected Off"
    }
    $toggle.Toggle()
    $toggled = $false
    for ($attempt = 0; $attempt -lt 40; $attempt++) {
        if ($toggle.Current.ToggleState -eq [System.Windows.Automation.ToggleState]::On) {
            $toggled = $true
            break
        }
        Start-Sleep -Milliseconds 150
    }
    if (-not $toggled) {
        throw 'TogglePattern did not change the checkbox to On'
    }
    Write-Output '[uia-smoke] checkbox: TogglePattern Off -> On'

    $input = Find-DescendantByName -Window $window -Name 'A11y Smoke Input'
    if ($null -eq $input -or $input.Current.ControlType -ne [System.Windows.Automation.ControlType]::Edit) {
        throw 'text input `A11y Smoke Input` was not exposed as an Edit element'
    }
    $value = $input.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    if ($null -eq $value) {
        throw 'text input does not expose ValuePattern'
    }
    if ($value.Current.Value -ne 'hello') {
        throw "text input value is '$($value.Current.Value)', expected 'hello'"
    }
    $value.SetValue('world')
    $updated = $false
    for ($attempt = 0; $attempt -lt 40; $attempt++) {
        if ($value.Current.Value -eq 'world') {
            $updated = $true
            break
        }
        Start-Sleep -Milliseconds 150
    }
    if (-not $updated) {
        throw 'ValuePattern.SetValue did not update the text input to `world`'
    }
    Write-Output '[uia-smoke] text input: ValuePattern hello -> world'

    $password = Find-DescendantByName -Window $window -Name 'A11y Smoke Password'
    if ($null -eq $password -or $password.Current.ControlType -ne [System.Windows.Automation.ControlType]::Edit) {
        throw 'password `A11y Smoke Password` was not exposed as an Edit element'
    }
    if (-not $password.Current.IsPassword) {
        throw 'password element does not report UIA IsPassword=true'
    }
    $secret = 'A11Y_SECRET_901'
    $leaked = $false
    $all = $window.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition
    )
    foreach ($element in $all) {
        try {
            if ($element.Current.Name -like "*$secret*") {
                $leaked = $true
            }
        } catch {}
        try {
            $pattern = $element.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
            if ($null -ne $pattern -and $pattern.Current.Value -like "*$secret*") {
                $leaked = $true
            }
        } catch {}
    }
    if ($leaked) {
        throw 'sensitive password value leaked into the UIA tree'
    }
    Write-Output '[uia-smoke] password: IsPassword=true, secret not present in UIA tree'

    $slider = Find-DescendantByName -Window $window -Name 'A11y Smoke Slider'
    if ($null -eq $slider -or $slider.Current.ControlType -ne [System.Windows.Automation.ControlType]::Slider) {
        throw 'slider `A11y Smoke Slider` was not exposed as a Slider element'
    }
    $range = $slider.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
    if ($null -eq $range) {
        throw 'slider does not expose RangeValuePattern'
    }
    if ([Math]::Abs([double]$range.Current.Value - 0.4) -gt 0.001) {
        throw "slider initial value is $($range.Current.Value), expected 0.4"
    }
    $range.SetValue(0.7)
    $moved = $false
    for ($attempt = 0; $attempt -lt 40; $attempt++) {
        if ([Math]::Abs([double]$range.Current.Value - 0.7) -le 0.001) {
            $moved = $true
            break
        }
        Start-Sleep -Milliseconds 150
    }
    if (-not $moved) {
        throw 'RangeValuePattern.SetValue did not update the slider to 0.7'
    }
    Write-Output '[uia-smoke] slider: RangeValuePattern 0.4 -> 0.7'
} catch {
    $failure = $_.Exception.Message
} finally {
    if ($null -ne $process -and -not $process.HasExited) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    if ($null -eq $previousSoft) {
        Remove-Item Env:Y901_FORCE_SOFT -ErrorAction SilentlyContinue
    } else {
        $env:Y901_FORCE_SOFT = $previousSoft
    }
    if ($null -eq $previousLifetime) {
        Remove-Item Env:Y901_A11Y_SMOKE_LIFETIME_MS -ErrorAction SilentlyContinue
    } else {
        $env:Y901_A11Y_SMOKE_LIFETIME_MS = $previousLifetime
    }
}

if ($null -ne $failure) {
    Write-Error "[uia-smoke] FAILED: $failure" -ErrorAction Continue
    exit 1
}

Write-Output '[uia-smoke] OK: real UIA window, button invoke, checkbox toggle, text value, slider range, password redaction'
exit 0
