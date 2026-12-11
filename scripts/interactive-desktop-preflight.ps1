function Get-Y901InteractiveDesktopState {
    [CmdletBinding()]
    param(
        [int]$SessionId = (Get-Process -Id $PID).SessionId
    )

    if (-not ('Y901DesktopPreflightWin32' -as [type])) {
        Add-Type @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class Y901DesktopPreflightWin32 {
    [DllImport("user32.dll", SetLastError = true)]
    public static extern IntPtr OpenInputDesktop(
        uint dwFlags,
        bool fInherit,
        uint dwDesiredAccess
    );
    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool CloseDesktop(IntPtr hDesktop);
    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool GetUserObjectInformation(
        IntPtr hObj,
        int nIndex,
        StringBuilder pvInfo,
        uint nLength,
        out uint lpnLengthNeeded
    );
}
'@
    }

    $lockProcesses = @(
        Get-Process -Name LockApp, LogonUI -ErrorAction SilentlyContinue |
            Where-Object { $_.SessionId -eq $SessionId } |
            ForEach-Object { $_.ProcessName } |
            Sort-Object -Unique
    )

    $desktopName = ''
    $desktopError = 0
    $handle = [Y901DesktopPreflightWin32]::OpenInputDesktop(0, $false, 0x0001)
    if ($handle -eq [IntPtr]::Zero) {
        $desktopError = [System.Runtime.InteropServices.Marshal]::GetLastWin32Error()
    } else {
        try {
            $buffer = [System.Text.StringBuilder]::new(512)
            [uint32]$needed = 0
            if ([Y901DesktopPreflightWin32]::GetUserObjectInformation(
                    $handle,
                    2,
                    $buffer,
                    512,
                    [ref]$needed)) {
                $desktopName = $buffer.ToString()
            } else {
                $desktopError = [System.Runtime.InteropServices.Marshal]::GetLastWin32Error()
            }
        } finally {
            [void][Y901DesktopPreflightWin32]::CloseDesktop($handle)
        }
    }

    $available = $false
    $reason = ''
    if ($lockProcesses.Count -gt 0) {
        $reason = "lock surface process(es) present: $($lockProcesses -join ', ') (session=$SessionId)"
    } elseif ($desktopError -ne 0) {
        $reason = "OpenInputDesktop failed (Win32 error=$desktopError)"
    } elseif (-not $desktopName) {
        $reason = 'input desktop name is unavailable'
    } elseif ($desktopName -ne 'Default') {
        $reason = "input desktop is '$desktopName', not 'Default'"
    } else {
        $available = $true
    }

    [pscustomobject]@{
        Available = $available
        Reason = $reason
        SessionId = $SessionId
        InputDesktop = $desktopName
        InputDesktopError = $desktopError
        LockProcesses = $lockProcesses
    }
}

function Stop-Y901EnvSkip {
    param(
        [string]$Source,
        [string]$Reason
    )

    Write-Host "SKIP[ENV]: $Reason"
    $marker = Join-Path $env:TEMP 'y901-test-skips.txt'
    try {
        [System.IO.File]::AppendAllText(
            $marker,
            "SKIP[ENV]: $Source $Reason" + [Environment]::NewLine,
            (New-Object System.Text.UTF8Encoding($false))
        )
    } catch {
        Write-Host "[$Source] WARN: skip marker write failed: $($_.Exception.Message)"
    }
    exit 0
}
