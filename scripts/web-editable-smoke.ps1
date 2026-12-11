<#
.SYNOPSIS
  Experimental M5-B editable ARIA mirror smoke test.

.DESCRIPTION
  Builds `y901-shell` with `web-editable-mirror` (implies `a11y`), runs the
  `a11y-editable`, `a11y-editable-multi` and `a11y-editable-textarea`
  Chrome CDP probes and verifies:
    - one non-sensitive TextInput or TextArea owns a contenteditable mirror;
    - hidden native proxies are aria-hidden and unfocused;
    - ASCII / Backspace / Unicode / real IME / select-all replacement;
    - real Chrome Ctrl+V through the external clipboard, single insertion, and
      framework Ctrl+Z / Ctrl+Y undo/redo for single-line and multiline mirrors;
    - single-line Enter is refused; multiline Enter creates exactly one newline;
    - a generated trailing U+200B sentinel is marked and removed, while a
      legitimate U+200B typed into the text is preserved;
    - sensitive password returns to the hidden type=password proxy;
    - same-count clone replacement, reorder, injected text/attrs, single-node
      deletion and cleared content layer all restore stable nodes;
    - two runtimes never own two editable mirrors at once, keep owner tokens
      distinct, and retain independent text buffers;
    - disposing the right runtime cleans its DOM/observer without breaking the
      left runtime's later mirror re-entry or text input;
    - `dispose()` removes the mirror/proxies.

  This bundle is experimental and deliberately excluded from the release wasm
  budget matrix. The default a11y smoke remains the release gate.

.EXAMPLE
  pwsh scripts/web-editable-smoke.ps1
  pwsh scripts/web-editable-smoke.ps1 -Dev
  pwsh scripts/web-editable-smoke.ps1 -Online
#>
[CmdletBinding()]
param(
    [switch]$Dev,
    [switch]$Online,
    [string]$EvidencePath = 'docs/evidence/cross-platform/web-smoke-2026-12-07-editable-textarea.log'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$cargoOffline = if ($Online -or $env:Y901_ONLINE -eq '1') { @() } else { @('--offline') }
$cargoTargetDir = if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    Join-Path $root 'target'
} else {
    [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
}
$log = [System.Collections.Generic.List[string]]::new()
function Emit([string]$text) {
    Write-Output $text
    $log.Add($text)
}

$server = $null
$chromeProc = $null
$exitCode = 0
try {
    if (-not (Test-Path -LiteralPath $cargoTargetDir)) {
        New-Item -ItemType Directory -Path $cargoTargetDir | Out-Null
    }
    $tmp = Join-Path $cargoTargetDir 'tmp'
    if (-not (Test-Path -LiteralPath $tmp)) {
        New-Item -ItemType Directory -Path $tmp | Out-Null
    }
    $env:TEMP = $tmp
    $env:TMP = $tmp
    $env:CARGO_TARGET_DIR = $cargoTargetDir

    . (Join-Path $PSScriptRoot 'wasm-bindgen-resolver.ps1')
    $bindgenSelection = Resolve-WorkspaceWasmBindgen -Root $root -ExplicitPath $env:WASM_BINDGEN
    $bindgen = $bindgenSelection.Path
    $profileName = if ($Dev) { 'debug' } else { 'release' }
    $buildArgs = @(
        'build', '-p', 'y901-shell', '--target', 'wasm32-unknown-unknown',
        '--features', 'web-editable-mirror,devtools'
    ) + $cargoOffline
    if (-not $Dev) { $buildArgs += '--release' }

    Emit ("== cargo {0}" -f ($buildArgs -join ' '))
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & cargo @buildArgs 2>&1 | Select-Object -Last 6 | ForEach-Object { Emit $_ }
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($code -ne 0) { throw "cargo build failed (exit $code)" }

    $wasm = Join-Path $cargoTargetDir (
        "wasm32-unknown-unknown\$profileName\y901_shell.wasm"
    )
    if (-not (Test-Path -LiteralPath $wasm)) { throw "missing wasm: $wasm" }
    Emit "== wasm-bindgen $wasm -> www\pkg-a11y-editable"
    $ErrorActionPreference = 'Continue'
    & $bindgen $wasm --target web --out-dir www\pkg-a11y-editable 2>&1 |
        Select-Object -Last 3 | ForEach-Object { Emit $_ }
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($code -ne 0) { throw "wasm-bindgen failed (exit $code)" }

    $dts = Get-Content www\pkg-a11y-editable\y901_shell.d.ts -Raw
    foreach ($fn in @(
        'y901_start_a11y_editable',
        'y901_start_a11y_editable_textarea'
    )) {
        if ($dts -notmatch [regex]::Escape("export function $fn")) {
            throw "pkg-a11y-editable missing $fn export"
        }
    }
    $bundleSize = (Get-Item www\pkg-a11y-editable\y901_shell_bg.wasm).Length
    Emit ("== bundle www/pkg-a11y-editable = {0:N0} B ({1})" -f $bundleSize, $profileName)
    Emit '[web-editable-smoke] NOTE: experimental bundle is excluded from release budgets.'

    $chrome = @(
        "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
        "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
        "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $chrome) { throw 'no Chrome/Edge available' }
    $node = (Get-Command node -ErrorAction SilentlyContinue).Source
    if (-not $node) { throw 'Node.js >= 22 is required' }
    $py = (Get-Command python -ErrorAction SilentlyContinue).Source
    if (-not $py) { throw 'python is required for the static server' }

    $port = 8700 + (Get-Random -Maximum 200)
    $server = Start-Process -FilePath $py `
        -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
        -WorkingDirectory (Join-Path $root 'www') -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 2

    $targetRoot = [IO.Path]::GetFullPath($cargoTargetDir)
    $targetPrefix = $targetRoot.TrimEnd([IO.Path]::DirectorySeparatorChar) +
        [IO.Path]::DirectorySeparatorChar
    $runs = @(
        [ordered]@{
            Name = 'single'
            Page = 'a11y-editable.html'
            Mode = 'a11y-editable'
            Profile = 'chrome-prof-editable'
        },
        [ordered]@{
            Name = 'multi'
            Page = 'multi-editable.html'
            Mode = 'a11y-editable-multi'
            Profile = 'chrome-prof-editable-multi'
        },
        [ordered]@{
            Name = 'textarea'
            Page = 'textarea-editable.html'
            Mode = 'a11y-editable-textarea'
            Profile = 'chrome-prof-editable-textarea'
        }
    )
    $probeResults = @{}
    foreach ($run in $runs) {
        if ($chromeProc) {
            Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
            $chromeProc = $null
            Start-Sleep -Milliseconds 250
        }
        $profile = Join-Path $cargoTargetDir $run.Profile
        $profileFull = [IO.Path]::GetFullPath($profile)
        if (-not $profileFull.StartsWith(
                $targetPrefix,
                [StringComparison]::OrdinalIgnoreCase)) {
            throw "refusing Chrome profile outside target: $profileFull"
        }
        if (Test-Path -LiteralPath $profileFull) {
            Remove-Item -LiteralPath $profileFull -Recurse -Force
        }
        $chromeArgs = @(
            '--headless=new', '--disable-gpu', '--no-sandbox', '--hide-scrollbars',
            '--window-size=1000,700', '--force-device-scale-factor=1',
            '--remote-debugging-port=0', '--remote-allow-origins=*',
            "--user-data-dir=$profileFull",
            "http://127.0.0.1:$port/$($run.Page)"
        )
        Emit ("== probe {0}: {1} [{2}]" -f $run.Name, $run.Page, $run.Mode)
        $chromeProc = Start-Process -FilePath $chrome -ArgumentList $chromeArgs `
            -PassThru -WindowStyle Hidden
        $devtools = Join-Path $profileFull 'DevToolsActivePort'
        $debugPort = 0
        for ($i = 0; $i -lt 100; $i++) {
            if (Test-Path -LiteralPath $devtools) {
                $first = Get-Content -LiteralPath $devtools -TotalCount 1 `
                    -ErrorAction SilentlyContinue
                if ($first -and [int]::TryParse($first, [ref]$debugPort)) { break }
            }
            Start-Sleep -Milliseconds 100
        }
        if ($debugPort -le 0) {
            throw "Chrome debug port is not ready for $($run.Page)"
        }

        $probeOut = & $node 'scripts\web-cdp-probe.mjs' "$debugPort" `
            $run.Page 30000 $run.Mode 2>&1 | Out-String
        if ($LASTEXITCODE -ne 0) {
            Emit $probeOut.Trim()
            throw "$($run.Mode) CDP probe failed"
        }
        $probeLine = ($probeOut -split "`r?`n" |
            Where-Object { $_ -like 'CDP_RESULT=*' } | Select-Object -Last 1)
        if (-not $probeLine) {
            throw "probe returned no CDP_RESULT: $($probeOut.Trim())"
        }
        $probeResults[$run.Name] =
            $probeLine.Substring('CDP_RESULT='.Length) | ConvertFrom-Json
    }
    $result = $probeResults.single
    $multi = $probeResults.multi
    $textarea = $probeResults.textarea
    $singlePasted = if ($result.clipboard.marker) {
        '全选替换' + $result.clipboard.marker
    } else {
        ''
    }
    $textareaPasted = if ($textarea.clipboard.marker) {
        "替换`n完成" + $textarea.clipboard.marker
    } else {
        ''
    }

    $zwsp = [string][char]0x200B
    $singleChecks = [ordered]@{
        emailMirror = (
            $result.email.activeY901Id -eq $result.ids.email -and
            $result.email.contenteditable -eq 'plaintext-only' -and
            $result.email.proxiesHidden -eq $true
        )
        emailAx = (
            $result.email.ax.role -eq 'textbox' -and
            $result.email.ax.name -eq '邮箱' -and
            $result.email.ax.focused -eq $true -and
            $result.email.proxyAxFocused -eq $false -and
            $result.email.textareaAxFocused -eq $false
        )
        ascii = (
            $result.ascii.text -eq 'abc' -and
            $result.ascii.mirrorText -eq 'abc'
        )
        backspace = (
            $result.backspace.text -eq 'ab' -and
            $result.backspace.mirrorText -eq 'ab'
        )
        unicode = (
            $result.unicode.text -eq 'ab你' -and
            $result.unicode.mirrorText -eq 'ab你' -and
            $result.unicode.enterText -eq 'ab你'
        )
        composition = (
            $result.composition.preedit -eq 'ni' -and
            $result.composition.composingText -eq 'ab你' -and
            $result.composition.committedText -eq 'ab你你' -and
            $result.composition.committedMirrorText -eq 'ab你你'
        )
        selectAll = (
            $result.selectAll.text -eq '全选替换' -and
            $result.selectAll.mirrorText -eq '全选替换' -and
            $result.selectAll.axValue -eq '全选替换' -and
            $result.selectAll.mirrorAnchor -eq 0
        )
        clipboard = (
            $singlePasted -ne '' -and
            $result.clipboard.pastedText -eq $singlePasted -and
            $result.clipboard.mirrorText -eq $singlePasted -and
            $result.clipboard.axValue -eq $singlePasted -and
            $result.clipboard.undoText -eq '全选替换' -and
            $result.clipboard.undoMirrorText -eq '全选替换' -and
            $result.clipboard.redoText -eq $singlePasted -and
            $result.clipboard.redoMirrorText -eq $singlePasted
        )
        phone = (
            $result.phone.text -eq '13800138000' -and
            $result.phone.mirrorText -eq '13800138000' -and
            $result.phone.axName -eq '电话'
        )
        sensitive = (
            $result.sensitive.type -eq 'password' -and
            $result.sensitive.ownedNodes -eq 0 -and
            $result.sensitive.contenteditableNodes -eq 0 -and
            $result.sensitive.proxyValueLength -eq 0 -and
            $result.sensitive.proxyValueEmpty -eq $true -and
            $result.sensitive.secretLeak.any -eq $false -and
            $result.sensitive.ax.focused -eq $true -and
            $result.sensitive.ax.value -eq ''
        )
        tamperClone = (
            $result.tamper.clone.sameNode -eq $true -and
            $result.tamper.clone.cloneConnected -eq $false
        )
        tamperReorder = (
            $result.tamper.reorder.rowsSameNode -eq $true -and
            $result.tamper.reorder.rowRefsMatch -eq $true
        )
        tamperInjection = (
            $result.tamper.injection.after.contentTextNodes -eq 0 -and
            $result.tamper.injection.after.tableTextNodes -eq 0 -and
            $result.tamper.injection.after.containerTextNodes -eq 0 -and
            $result.tamper.injection.after.fakeConnected -eq $false -and
            $result.tamper.injection.after.phoneAriaHidden -eq $null -and
            $result.tamper.injection.after.phoneFake -eq $null -and
            $result.tamper.injection.after.phoneOwner -ne $null -and
            $result.tamper.injection.after.phoneEditable -eq 'plaintext-only'
        )
        tamperRemove = (
            $result.tamper.remove.sameNode -eq $true -and
            $result.tamper.remove.connected -eq $true
        )
        tamperClear = (
            $result.tamper.clear.nodeCount -eq $result.tamper.baseline.nodeCount -and
            $result.tamper.clear.phoneSameNode -eq $true -and
            $result.tamper.clear.emailSameNode -eq $true
        )
        restoredMirror = (
            $result.tamper.restoredMirror.activeY901Id -eq $result.ids.phone -and
            $result.tamper.restoredMirror.owned -eq 1
        )
        dispose = (
            $result.disposal.ariaContainerExists -eq $false -and
            $result.disposal.imeExists -eq $false -and
            $result.disposal.textareaExists -eq $false -and
            $result.disposal.ownedNodes -eq 0 -and
            $result.disposal.contenteditableNodes -eq 0
        )
    }
    $multiChecks = [ordered]@{
        mirrorPair = (
            $multi.left.mirror -eq $multi.initial.left -and
            $multi.right.mirror -eq $multi.initial.right
        )
        leftTyping = (
            $multi.left.typed -eq ($multi.initial.left + 'L') -and
            $multi.right.untouchedByLeft -eq $multi.initial.right
        )
        rightTyping = (
            $multi.right.typed -eq ($multi.initial.right + 'R') -and
            $multi.isolation.leftStill -eq $multi.left.typed
        )
        ownership = (
            $multi.owners.distinct -eq $true -and
            $multi.owners.left -like 'y901-left-*' -and
            $multi.owners.right -like 'y901-right-*'
        )
        idleIsolation = (
            $multi.left.idleOwned -eq 0 -and
            $multi.left.idleContenteditable -eq 0 -and
            $multi.right.idleOwned -eq 0 -and
            $multi.right.idleContenteditable -eq 0
        )
        disposeRight = ($multi.right.disposed -eq $true)
        resumeLeft = (
            $multi.isolation.leftAgain -eq $multi.left.typed -and
            $multi.isolation.leftFinal -eq ($multi.left.typed + 'K')
        )
    }
    $textareaChecks = [ordered]@{
        initialMirror = (
            $textarea.initial.text -eq "第一行`n第二行" -and
            $textarea.initial.mirrorText -eq "第一行`n第二行" -and
            $textarea.initial.style -match 'white-space:\s*pre-wrap'
        )
        initialAx = (
            $textarea.initial.ax.role -eq 'textbox' -and
            $textarea.initial.ax.name -eq '备注' -and
            $textarea.initial.ax.focused -eq $true -and
            $textarea.initial.ax.multiline -eq $true -and
            $textarea.initial.proxyAxFocused -eq $false -and
            $textarea.initial.textareaAxFocused -eq $false
        )
        zeroWidth = (
            $textarea.zeroWidth.text -eq ("第一行`n第二行" + $zwsp) -and
            $textarea.zeroWidth.mirrorText -eq $textarea.zeroWidth.text -and
            $textarea.zeroWidth.tailSentinel -eq $false -and
            $textarea.zeroWidth.removedText -eq "第一行`n第二行"
        )
        tailSentinel = (
            $textarea.initial.tailSentinel -eq $false -and
            $textarea.enter.tailSentinel -eq $true
        )
        ascii = (
            $textarea.ascii.text -eq "第一行`n第二行abc" -and
            $textarea.ascii.backspaceText -eq "第一行`n第二行ab"
        )
        enter = (
            $textarea.enter.text -eq "第一行`n第二行abc`n" -and
            $textarea.enter.mirrorText -eq $textarea.enter.text -and
            $textarea.enter.continuedText -eq "第一行`n第二行abc`nz"
        )
        composition = (
            $textarea.composition.preedit -eq 'ni' -and
            $textarea.composition.committedText -eq "第一行`n第二行abc`nz你" -and
            $textarea.composition.committedMirrorText -eq $textarea.composition.committedText
        )
        selectAll = (
            $textarea.selectAll.text -eq "替换`n完成" -and
            $textarea.selectAll.mirrorText -eq $textarea.selectAll.text -and
            $textarea.selectAll.axValue -eq $textarea.selectAll.text -and
            $textarea.selectAll.axMultiline -eq $true
        )
        clipboard = (
            $textareaPasted -ne '' -and
            $textarea.clipboard.pastedText -eq $textareaPasted -and
            $textarea.clipboard.mirrorText -eq $textareaPasted -and
            $textarea.clipboard.axValue -eq $textareaPasted -and
            $textarea.clipboard.undoText -eq "替换`n完成" -and
            $textarea.clipboard.undoMirrorText -eq "替换`n完成" -and
            $textarea.clipboard.redoText -eq $textareaPasted -and
            $textarea.clipboard.redoMirrorText -eq $textareaPasted
        )
        singleLine = (
            $textarea.singleLine.text -eq 'tail' -and
            $textarea.singleLine.mirrorText -eq 'tail' -and
            $textarea.singleLine.multiline -eq 'false' -and
            $textarea.singleLine.style -eq '' -and
            $textarea.singleLine.noteCleaned.contenteditable -eq $null -and
            $textarea.singleLine.noteCleaned.owner -eq $null -and
            $textarea.singleLine.noteCleaned.style -eq $null -and
            $textarea.singleLine.ax.name -eq '切换目标' -and
            $textarea.singleLine.ax.multiline -eq $false -and
            $textarea.singleLine.enterText -eq 'tail' -and
            $textarea.singleLine.enterMirrorText -eq 'tail'
        )
        restore = (
            $textarea.restore.text -eq $textareaPasted -and
            $textarea.restore.mirrorText -eq $textarea.restore.text -and
            $textarea.restore.style -match 'white-space:\s*pre-wrap' -and
            $textarea.restore.ax.focused -eq $true -and
            $textarea.restore.ax.multiline -eq $true
        )
        dispose = (
            $textarea.disposal.ariaContainerExists -eq $false -and
            $textarea.disposal.imeExists -eq $false -and
            $textarea.disposal.textareaExists -eq $false -and
            $textarea.disposal.ownedNodes -eq 0 -and
            $textarea.disposal.contenteditableNodes -eq 0
        )
    }
    foreach ($entry in $singleChecks.GetEnumerator()) {
        Emit ("[web-editable-smoke] single.{0}={1}" -f $entry.Key, $entry.Value)
    }
    foreach ($entry in $multiChecks.GetEnumerator()) {
        Emit ("[web-editable-smoke] multi.{0}={1}" -f $entry.Key, $entry.Value)
    }
    foreach ($entry in $textareaChecks.GetEnumerator()) {
        Emit ("[web-editable-smoke] textarea.{0}={1}" -f $entry.Key, $entry.Value)
    }
    $failed = @(
        $singleChecks.GetEnumerator() |
            Where-Object { -not $_.Value } |
            ForEach-Object { "single.$($_.Key)" }
        $multiChecks.GetEnumerator() |
            Where-Object { -not $_.Value } |
            ForEach-Object { "multi.$($_.Key)" }
        $textareaChecks.GetEnumerator() |
            Where-Object { -not $_.Value } |
            ForEach-Object { "textarea.$($_.Key)" }
    )
    if ($failed.Count -gt 0) {
        Emit ("[web-editable-smoke] FAIL checks: {0}" -f ($failed -join ', '))
        $exitCode = 1
    } else {
        Emit ("[web-editable-smoke] mirror owner={0}" -f $result.email.owner)
        Emit ("[web-editable-smoke] baseline nodes={0}" -f $result.tamper.baseline.nodeCount)
        Emit ("[web-editable-smoke] multi owners={0},{1}" -f `
            $multi.owners.left, $multi.owners.right)
        Emit ("[web-editable-smoke] textarea='{0}' single={1}" -f `
            ($textarea.restore.text -replace "`n", '\n'), $textarea.singleLine.multiline)
        Emit 'WEB EDITABLE MIRROR SMOKE: PASS'
        $exitCode = 0
    }
} catch {
    Emit ("[web-editable-smoke] FAIL: {0}" -f $_.Exception.Message)
    $exitCode = 1
} finally {
    if ($chromeProc) {
        Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
    }
    if ($server) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
    if ($EvidencePath) {
        $evidenceFull = if ([IO.Path]::IsPathRooted($EvidencePath)) {
            [IO.Path]::GetFullPath($EvidencePath)
        } else {
            [IO.Path]::GetFullPath((Join-Path $root $EvidencePath))
        }
        $parent = Split-Path -Parent $evidenceFull
        if (-not (Test-Path -LiteralPath $parent)) {
            New-Item -ItemType Directory -Path $parent -Force | Out-Null
        }
        $header = @(
            "Y901 web editable ARIA mirror smoke",
            "date=$(Get-Date -Format o)",
            "commit=$(git rev-parse HEAD)",
            "profile=$(if ($Dev) { 'dev' } else { 'release' })",
            ''
        )
        ($header + $log) | Set-Content -LiteralPath $evidenceFull -Encoding utf8
        Write-Output ("[web-editable-smoke] evidence: {0}" -f $evidenceFull)
    }
}
exit $exitCode
