# NVDA 实机音频验收：UIA 驱动 + 真实语音事件 + 默认扬声器回环。
#
# 与 scripts/dump-a11y-uia.ps1 的分工：
# - dump-a11y-uia.ps1 只证明"语义树里有什么"；
# - 本脚本启动真实 NVDA、操作控件、录制默认扬声器，并要求 NVDA 日志出现
#   对应播报事件。加 -Asr 后再用本地 Whisper 把真实音频转成可搜索文本。
#
# 前置：
#   python -m pip install soundcard
#   python -m pip install faster-whisper        # 仅 -Asr 需要
#
# 用法：
#   powershell -NoProfile -File scripts/nvda-a11y-audio-smoke.ps1 -Asr
#
# 若当前桌面已锁定或处于安全桌面，脚本会立即输出 SKIP[ENV] 并以 0 退出；
# 这种情况没有执行 UIA/语音验收，不能当作读屏通过证据。
#
# 说明：音频只留在 target/，不提交进 docs/；证据日志记录路径/hash/统计。
param(
    [string]$Nvda = '',
    [string]$Demo = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\debug\examples\a11y_demo.exe'),
    [string]$Log = "$env:TEMP\nvda-a11y-audio-smoke.log",
    [string]$Config = "$env:TEMP\nvda-a11y-config",
    [string]$Wav = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\nvda-a11y-audio-smoke.wav'),
    [string]$RecordLog = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\nvda-a11y-audio-smoke-record.json'),
    [string]$AsrOut = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\nvda-a11y-audio-smoke-asr.json'),
    [string]$EvidenceOut = (Join-Path (Split-Path -Parent $PSScriptRoot) ('docs\evidence\cross-platform\a11y-nvda-audio-windows-' + (Get-Date -Format 'yyyy-MM-dd') + '.log')),
    [int]$Seconds = 118,
    [switch]$Asr,
    [switch]$SkipBuild,
    [switch]$NoAudio
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'interactive-desktop-preflight.ps1')
$actions = [System.Collections.Generic.List[string]]::new()

$currentHead = ''
$currentDirty = -1
if (Get-Command git -ErrorAction SilentlyContinue) {
    $currentHead = ((& git -C $root rev-parse HEAD 2>$null) -join '').Trim()
    if ($LASTEXITCODE -ne 0) { $currentHead = '' }
    $dirtyEntries = @(& git -C $root status --porcelain 2>$null)
    if ($LASTEXITCODE -eq 0) { $currentDirty = $dirtyEntries.Count }
}
$scriptHash = (Get-FileHash -LiteralPath $PSCommandPath -Algorithm SHA256).Hash

function Write-NvdaEvidence([string]$Text) {
    $evidenceDir = Split-Path -Parent $EvidenceOut
    if ($evidenceDir) { New-Item -ItemType Directory -Force -Path $evidenceDir | Out-Null }
    [System.IO.File]::WriteAllText(
        $EvidenceOut,
        $Text,
        (New-Object System.Text.UTF8Encoding($false))
    )
}

# Remove prior PASS/SKIP evidence before any prerequisite or desktop check can
# exit. Otherwise a skipped run leaves an older success log as the newest file.
foreach ($path in @($Log, $Wav, $RecordLog, $AsrOut, $EvidenceOut)) {
    if ($path -and (Test-Path -LiteralPath $path)) {
        Remove-Item -LiteralPath $path -Force
    }
}

if (-not $Nvda) {
    $nvdaCandidates = @(
        "$env:LOCALAPPDATA\NVDA-portable-20261201\nvda.exe",
        "$env:ProgramFiles\NVDA\nvda.exe",
        "${env:ProgramFiles(x86)}\NVDA\nvda.exe"
    )
    $Nvda = $nvdaCandidates | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
}
if (-not $Nvda) {
    throw '找不到 NVDA：用 -Nvda <path> 指定 nvda.exe'
}

function Note([string]$message) {
    $script:actions.Add($message)
    Write-Host $message
}

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms

Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Y901NvdaWin32 {
    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
}
'@

function Post-Key {
    param([IntPtr]$Hwnd, [int]$VirtualKey)
    [Y901NvdaWin32]::PostMessage($Hwnd, 0x0100, [IntPtr]$VirtualKey, [IntPtr]::Zero) | Out-Null
    Start-Sleep -Milliseconds 80
    [Y901NvdaWin32]::PostMessage($Hwnd, 0x0101, [IntPtr]$VirtualKey, [IntPtr]::Zero) | Out-Null
}

function Find-ByTypeAndName {
    param($Root, [string]$Name, $ControlType)
    $all = $Root.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition
    )
    foreach ($element in $all) {
        if ($element.Current.Name -eq $Name -and
            $element.Current.ControlType -eq $ControlType) {
            return $element
        }
    }
    return $null
}

function Focus-Wait {
    param($Element, [string]$Label, [int]$Ms = 2400)
    if ($null -eq $Element) {
        Note "focus-missing=$Label"
        return
    }
    try {
        $Element.SetFocus()
        Note "focus=$Label"
    } catch {
        Note ("focus-error=$Label " + $_.Exception.Message)
    }
    Start-Sleep -Milliseconds $Ms
}

function Speak-Wait {
    param([string]$Label, [int]$Ms = 2400)
    Note "wait=$Label"
    Start-Sleep -Milliseconds $Ms
}

if (-not (Test-Path $Nvda)) { throw "找不到 NVDA：$Nvda" }
if (-not (Get-Command python -ErrorAction SilentlyContinue)) {
    throw '找不到 python；音频回环需要 python + soundcard'
}
if (-not $NoAudio) {
    & python -c 'import soundcard' 2>$null
    if ($LASTEXITCODE -ne 0) {
        throw '缺少 soundcard：python -m pip install soundcard'
    }
}

$desktopState = Get-Y901InteractiveDesktopState
if (-not $desktopState.Available) {
    $skipEvidence = @(
        '# NVDA 实机音频验收：环境 SKIP',
        '# 工具：scripts/nvda-a11y-audio-smoke.ps1',
        '',
        '## 来源',
        "HEAD=$currentHead",
        "WORKTREE_DIRTY=$currentDirty",
        "SCRIPT_SHA256=$scriptHash",
        ('generated_at=' + (Get-Date).ToString('o')),
        '',
        '## 结果',
        "skip_reason=$($desktopState.Reason)",
        'NVDA_AUDIO_SMOKE_SKIP'
    ) -join "`n"
    Write-NvdaEvidence $skipEvidence
    Stop-Y901EnvSkip -Source 'nvda-a11y-audio-smoke' -Reason $desktopState.Reason
}

if (-not $SkipBuild) {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & cargo build -p y901-shell --features a11y --example a11y_demo --offline
    $buildCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($buildCode -ne 0) { throw 'a11y_demo 构建失败' }
}
if (-not (Test-Path $Demo)) { throw "找不到示例：$Demo" }
$nvdaHash = (Get-FileHash -LiteralPath $Nvda -Algorithm SHA256).Hash
$demoHash = (Get-FileHash -LiteralPath $Demo -Algorithm SHA256).Hash
New-Item -ItemType Directory -Force -Path $Config | Out-Null

$nvdaProc = $null
$demoProc = $null
$recProc = $null
$recordInfo = $null
$sliderAfter = $null
$sliderExpected = $null
$numberAfter = $null
$treeDown = $null
$treeRight = $null
$tabFocus = [System.Collections.Generic.List[string]]::new()
$windowDescendants = 0
$failureMessages = [System.Collections.Generic.List[string]]::new()

try {
    $nvdaProc = Start-Process -FilePath $Nvda `
        -ArgumentList @('-m', '-f', $Log, '-l', '12', '-c', $Config) `
        -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 5

    $rootElement = [System.Windows.Automation.AutomationElement]::RootElement
    $updateName = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::NameProperty, 'NVDA 更新')
    $update = $rootElement.FindFirst(
        [System.Windows.Automation.TreeScope]::Children, $updateName)
    if ($update) {
        $update.SetFocus()
        [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
        Start-Sleep -Milliseconds 800
    }

    if (-not $NoAudio) {
        $env:PYTHONUTF8 = '1'
        $env:PYTHONIOENCODING = 'utf-8'
        $recordArgs = @(
            (Join-Path $PSScriptRoot 'nvda-loopback-record.py'),
            '--out', $Wav,
            '--seconds', "$Seconds",
            '--samplerate', '48000'
        )
        $recProc = Start-Process -FilePath 'python' -ArgumentList $recordArgs `
            -PassThru -WindowStyle Hidden -RedirectStandardOutput $RecordLog
        Start-Sleep -Seconds 2
        Note 'recording=started'
    }

    $demoProc = Start-Process -FilePath $Demo -PassThru
    $hwnd = [IntPtr]::Zero
    for ($i = 0; $i -lt 60; $i++) {
        Start-Sleep -Milliseconds 250
        $demoProc.Refresh()
        if ($demoProc.MainWindowHandle -ne [IntPtr]::Zero) {
            $hwnd = $demoProc.MainWindowHandle
            break
        }
    }
    if ($hwnd -eq [IntPtr]::Zero) { throw 'a11y_demo 窗口没有出现' }

    [Y901NvdaWin32]::ShowWindow($hwnd, 9) | Out-Null
    [Y901NvdaWin32]::SetForegroundWindow($hwnd) | Out-Null
    Start-Sleep -Seconds 3

    $window = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
    for ($i = 0; $i -lt 40; $i++) {
        $desc = $window.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition
        )
        if ($desc.Count -gt 0) { break }
        Start-Sleep -Milliseconds 250
    }
    $windowDescendants = $desc.Count
    Note "window=$($window.Current.Name) descendants=$windowDescendants"

    $window.SetFocus()
    Speak-Wait 'window' 2600

    $button = Find-ByTypeAndName $window '保存（Ctrl+S）' ([System.Windows.Automation.ControlType]::Button)
    Focus-Wait $button 'save-button'
    if ($button) {
        $invoke = $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
        $invoke.Invoke()
    }
    Speak-Wait 'save-action' 3000

    $check = Find-ByTypeAndName $window '启用同步' ([System.Windows.Automation.ControlType]::CheckBox)
    Focus-Wait $check 'checkbox'
    if ($check) {
        $toggle = $check.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        $toggle.Toggle()
    }
    Speak-Wait 'checkbox-action' 2800

    $switch = Find-ByTypeAndName $window '启用同步' ([System.Windows.Automation.ControlType]::Button)
    Focus-Wait $switch 'switch'
    if ($switch) {
        $toggle = $switch.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        $toggle.Toggle()
    }
    Speak-Wait 'switch-action' 2800

    $slider = Find-ByTypeAndName $window '音量' ([System.Windows.Automation.ControlType]::Slider)
    Focus-Wait $slider 'slider'
    if ($slider) {
        $range = $slider.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
        $range.SetValue(0.75)
        $step = 0.0
        try { $step = [double]$range.Current.SmallChange } catch { $step = 0.0 }
        if ([double]::IsNaN($step) -or $step -le 0.0) { $step = 0.01 }
        $sliderExpected = [math]::Round(0.75 + $step, 2)
        Note "slider-step=$step slider-expected=$sliderExpected"
    }
    Speak-Wait 'slider-action' 2800
    Post-Key $hwnd 0x27
    Speak-Wait 'slider-right' 2600
    if ($slider) {
        $range = $slider.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
        $sliderAfter = [math]::Round([double]$range.Current.Value, 2)
        Note "slider-after-right=$sliderAfter"
    }

    # 0.14 split NumberInput out of text_input; AccessKit now exports a
    # SpinButton, which UIA exposes as ControlType.Spinner. Keep the Edit
    # fallback so the acceptance script still works against 0.13.x.
    $number = Find-ByTypeAndName $window '重试次数' ([System.Windows.Automation.ControlType]::Spinner)
    if ($null -eq $number) {
        $number = Find-ByTypeAndName $window '重试次数' ([System.Windows.Automation.ControlType]::Edit)
    }
    Focus-Wait $number 'number-input'
    if ($number) {
        $range = $number.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
        $range.SetValue(43)
    }
    Speak-Wait 'number-action' 2800
    Post-Key $hwnd 0x26
    Speak-Wait 'number-up' 2600
    if ($number) {
        $range = $number.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
        $numberAfter = [math]::Round([double]$range.Current.Value, 0)
        Note "number-after-up=$numberAfter"
    }

    $edit = Find-ByTypeAndName $window '备注' ([System.Windows.Automation.ControlType]::Edit)
    Focus-Wait $edit 'edit'
    [System.Windows.Forms.SendKeys]::SendWait('A')
    Speak-Wait 'edit-action' 2800

    $list = Find-ByTypeAndName $window '待办事项' ([System.Windows.Automation.ControlType]::List)
    if ($list) {
        Note "list-present=True focusable=$($list.Current.IsKeyboardFocusable)"
    } else {
        Note 'list-present=False'
    }

    $combo = Find-ByTypeAndName $window '优先级' ([System.Windows.Automation.ControlType]::ComboBox)
    Focus-Wait $combo 'combo'

    $table = Find-ByTypeAndName $window '告警统计' ([System.Windows.Automation.ControlType]::Table)
    Focus-Wait $table 'table'

    $tree = Find-ByTypeAndName $window '设置' ([System.Windows.Automation.ControlType]::Tree)
    Focus-Wait $tree 'tree'
    if ($tree) {
        $treeFocused = [System.Windows.Automation.AutomationElement]::FocusedElement
        Note "tree-focus=$($treeFocused.Current.Name) type=$($treeFocused.Current.ControlType.ProgrammaticName)"
        Post-Key $hwnd 0x28
        Speak-Wait 'tree-down' 2000
        $treeItem = [System.Windows.Automation.AutomationElement]::FocusedElement
        $treeDown = $treeItem.Current.Name
        Note "tree-down-focus=$treeDown type=$($treeItem.Current.ControlType.ProgrammaticName)"
        Post-Key $hwnd 0x27
        Speak-Wait 'tree-right' 2200
        $treeChild = [System.Windows.Automation.AutomationElement]::FocusedElement
        $treeRight = $treeChild.Current.Name
        Note "tree-right-focus=$treeRight type=$($treeChild.Current.ControlType.ProgrammaticName)"
    }

    $alert = Find-ByTypeAndName $window '这是一个告警' ([System.Windows.Automation.ControlType]::Text)
    if ($alert) {
        Note "alert-present=True focusable=$($alert.Current.IsKeyboardFocusable)"
    } else {
        Note 'alert-present=False'
    }

    Focus-Wait $button 'tab-order-start' 1200
    for ($i = 0; $i -lt 9; $i++) {
        Post-Key $hwnd 0x09
        Start-Sleep -Milliseconds 1700
        $focused = [System.Windows.Automation.AutomationElement]::FocusedElement
        $entry = "$($focused.Current.Name)|$($focused.Current.ControlType.ProgrammaticName.Replace('ControlType.',''))"
        $tabFocus.Add($entry)
        Note "tab-$i=$entry"
    }

    $statusText = $window.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition
    ) | Where-Object { $_.Current.Name -like '已保存*' } | Select-Object -First 1
    if ($statusText) {
        Note "status=$($statusText.Current.Name)"
    } else {
        Note 'status=missing'
    }

    if ($recProc) {
        if (-not $recProc.WaitForExit(180000)) {
            try { $recProc.Kill() } catch {}
            throw '音频录制超时'
        }
    }
} finally {
    if ($recProc -and -not $recProc.HasExited) {
        try { $recProc.Kill() } catch {}
    }
    if ($demoProc -and -not $demoProc.HasExited) {
        $demoProc.CloseMainWindow() | Out-Null
        Start-Sleep -Milliseconds 500
        if (-not $demoProc.HasExited) { Stop-Process -Id $demoProc.Id -Force }
    }
    if ($nvdaProc -and -not $nvdaProc.HasExited) {
        & $Nvda -q 2>$null | Out-Null
        Start-Sleep -Seconds 2
        if (-not $nvdaProc.HasExited) { Stop-Process -Id $nvdaProc.Id -Force }
    }
}

$speechLines = @()
if (Test-Path $Log) {
    $speechMatches = Select-String -LiteralPath $Log `
        -Pattern '^IO - speech\.speech\.speak' -Context 0,1
    $allSpeech = @($speechMatches | ForEach-Object { $_.Context.PostContext })
    $speechLines = @($allSpeech | Where-Object {
        $_ -match 'Y901 无障碍验收|保存（Ctrl\+S）|已保存 1 次|启用同步|音量|重试次数|备注|优先级|告警统计|设置.*树视图|1 级.*配置|网络|0\.\d\d|44' -and
        $_ -notmatch 'magpie|ChatGPT|HF_ENDPOINT|pwsh|终端'
    })
}

if ($null -ne $sliderExpected) {
    $sliderExpectedText = $sliderExpected.ToString('0.00', [System.Globalization.CultureInfo]::InvariantCulture)
} else {
    $sliderExpectedText = '0.76'
}
$required = @(
    'Y901 无障碍验收',
    '保存（Ctrl+S）',
    '已保存 1 次',
    '启用同步',
    '已选中',
    '切换按钮',
    '未按下',
    'off',
    '音量',
    '0.50',
    $sliderExpectedText,
    '重试次数',
    '42',
    '44',
    '备注',
    '可编辑文本',
    '优先级',
    '告警统计',
    '设置',
    '树视图',
    '配置',
    '网络'
)
$missing = @($required | Where-Object {
    $needle = $_
    -not ($speechLines | Where-Object { $_ -like "*$needle*" })
})
if ($missing.Count -gt 0) {
    $failureMessages.Add('MISSING_SPEECH=' + ($missing -join ','))
}
if ($null -eq $sliderAfter -or $null -eq $sliderExpected -or [math]::Abs($sliderAfter - $sliderExpected) -gt 0.001) {
    $failureMessages.Add("SLIDER_RIGHT=$sliderAfter (期望 $sliderExpected)")
}
if ($null -eq $numberAfter -or $numberAfter -ne 44) {
    $failureMessages.Add("NUMBER_UP=$numberAfter (期望 44)")
}
if ($treeDown -ne '配置') {
    $failureMessages.Add("TREE_DOWN=$treeDown (期望 配置)")
}
if ($treeRight -ne '网络') {
    $failureMessages.Add("TREE_RIGHT=$treeRight (期望 网络)")
}
$expectedTabs = @(
    '启用同步|CheckBox',
    '启用同步|Button',
    '音量|Slider',
    '重试次数|Spinner',
    '备注|Edit',
    '优先级|ComboBox',
    '告警统计|Table',
    '网络|TreeItem',
    '保存（Ctrl+S）|Button'
)
if (($tabFocus -join "`n") -ne ($expectedTabs -join "`n")) {
    $failureMessages.Add('TAB_ORDER=' + ($tabFocus -join ','))
}

$audioText = 'Audio: skipped (-NoAudio)'
$audioHash = ''
if (-not $NoAudio) {
    if (-not (Test-Path $RecordLog) -or (Get-Item $RecordLog).Length -eq 0) {
        $failureMessages.Add('AUDIO_RECORD_LOG_MISSING')
        $audioText = 'Audio: recorder log missing'
    } else {
        $recordInfo = Get-Content -LiteralPath $RecordLog -Raw -Encoding UTF8 | ConvertFrom-Json
        if (-not (Test-Path $Wav)) {
            $failureMessages.Add('AUDIO_WAV_MISSING')
            $audioText = 'Audio: WAV missing'
        } else {
            $audioHash = (Get-FileHash -LiteralPath $Wav -Algorithm SHA256).Hash
            if (-not $recordInfo.non_silent) {
                $failureMessages.Add('AUDIO_SILENT')
            }
            $audioText = @(
                "speaker=$($recordInfo.speaker)",
                "samplerate=$($recordInfo.samplerate)",
                "seconds=$($recordInfo.seconds)",
                "frames=$($recordInfo.frames)",
                "channels=$($recordInfo.channels)",
                "peak=$($recordInfo.peak)",
                "rms=$($recordInfo.rms)",
                "non_silent=$($recordInfo.non_silent)",
                "wav=$Wav",
                "sha256=$audioHash"
            ) -join "`n"
        }
    }
}

$asrText = 'ASR: skipped (use -Asr)'
if ($Asr) {
    if ($NoAudio -or -not (Test-Path $Wav)) {
        $failureMessages.Add('ASR_WAV_MISSING')
    } else {
        $asrArgs = @(
            (Join-Path $PSScriptRoot 'nvda-a11y-asr.py'),
            '--wav', $Wav,
            '--out', $AsrOut
        )
        & python @asrArgs
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path $AsrOut)) {
            $failureMessages.Add('ASR_FAILED')
        } else {
            $asrPayload = Get-Content -LiteralPath $AsrOut -Raw -Encoding UTF8 | ConvertFrom-Json
            $asrText = @(
                "model=$($asrPayload.model) device=$($asrPayload.device) compute_type=$($asrPayload.compute_type)",
                "language=$($asrPayload.language) probability=$($asrPayload.language_probability)",
                "json=$AsrOut",
                '',
                (($asrPayload.segments | ForEach-Object {
                    '[{0:N2}-{1:N2}] {2}' -f $_.start, $_.end, $_.text
                }) -join "`n")
            ) -join "`n"
        }
    }
}

$result = if ($failureMessages.Count -eq 0) {
    'NVDA_AUDIO_SMOKE_OK'
} else {
    'NVDA_AUDIO_SMOKE_FAILED'
}
$scope = @(
    '覆盖：真实 NVDA 进程、UIA 动作、默认扬声器 WASAPI 回环、NVDA speech.speak 事件。',
    '覆盖：标题/按钮/状态行/复选框/开关/滑杆/数值框/文本框/组合框/表格/树及树节点/Tab 顺序。',
    '边界：静态列表容器不是键盘焦点目标；UIA 树有 List + 项名，但本轮音频不声称完成浏览模式逐项朗读。',
    '边界：初始告警在窗口首次出现时未自动播报；UIA 树有名字。Polite 状态行已实际播报。',
    '边界：不是人耳对重音、停顿、语音自然度的主观验收。'
) -join "`n"
$scriptEvidencePath = [System.IO.Path]::GetFullPath($PSCommandPath)
$nvdaEvidencePath = [System.IO.Path]::GetFullPath($Nvda)
$demoEvidencePath = [System.IO.Path]::GetFullPath($Demo)
$evidenceHeader = @(
    '# NVDA 2026.2 实机音频验收（真实语音事件 + 扬声器回环）',
    '# 工具：scripts/nvda-a11y-audio-smoke.ps1',
    '# 目标：target/debug/examples/a11y_demo.exe（--features a11y）',
    ('# 时间：' + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss')),
    '',
    '## 来源',
    "HEAD=$currentHead",
    "WORKTREE_DIRTY=$currentDirty",
    "SCRIPT_SHA256=$scriptHash",
    "NVDA_SHA256=$nvdaHash",
    "DEMO_SHA256=$demoHash",
    "SCRIPT_PATH=$scriptEvidencePath",
    "NVDA_PATH=$nvdaEvidencePath",
    "DEMO_PATH=$demoEvidencePath",
    ('generated_at=' + (Get-Date).ToString('o')),
    '',
    '## 环境',
    "NVDA=$Nvda",
    "config=$Config",
    'voice=HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech_OneCore\Voices\Tokens\MSTTS_V110_zhCN_HuihuiM',
    "descendants=$windowDescendants",
    '',
    '## 范围与边界',
    $scope,
    '',
    '## UIA 动作',
    ($actions -join "`n"),
    '',
    '## NVDA speech.speak（过滤到 Y901）',
    ($speechLines -join "`n"),
    '',
    '## 音频回环',
    $audioText,
    '',
    '## ASR',
    $asrText,
    '',
    '## 结果',
    $result,
    ($failureMessages -join "`n")
) -join "`n"

Write-NvdaEvidence $evidenceHeader

Write-Host ''
Write-Host "evidence=$EvidenceOut"
if (-not $NoAudio) { Write-Host "wav=$Wav sha256=$audioHash" }
if ($Asr) { Write-Host "asr=$AsrOut" }
if ($failureMessages.Count -gt 0) {
    $failureMessages | ForEach-Object { Write-Host $_ -ForegroundColor Red }
    exit 1
}
Write-Host $result -ForegroundColor Green
exit 0
