<#
.SYNOPSIS
  在 Windows 隐藏桌面、Idle 优先级和后台日志中运行构建/测试命令。

.DESCRIPTION
  脚本通过 Win32 CreateDesktop + CreateProcess(lpDesktop=...) 启动子进程。
  子进程的窗口只创建在私有桌面，不占用用户当前桌面、前台焦点或任务栏。
  这不是切换浏览器虚拟桌面；用户当前桌面保持不动。

  默认限制为单线程 Cargo 构建、2 个测试线程，并把进程优先级设为 Idle。
  日志写入 target\hidden-runs。

.EXAMPLE
  pwsh -NoProfile -File scripts/run-hidden.ps1 `
    -FilePath cargo -Arguments test,-p,y901-widgets,--lib

.EXAMPLE
  pwsh -NoProfile -File scripts/run-hidden.ps1 `
    -FilePath cargo -Arguments test,--workspace -Name workspace -TimeoutSec 1800

.EXAMPLE
  # 只有确实需要前台窗口/输入桌面的测试才使用；默认不要用。
  pwsh -NoProfile -File scripts/run-hidden.ps1 `
    -FilePath cargo -Arguments test,-p,y901-backend-win32 -Desktop Current
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$FilePath,

    [string[]]$Arguments = @(),

    [string]$WorkingDirectory = '',

    [string]$Name = 'run',

    [string]$LogDirectory = '',

    [ValidateSet('Idle', 'BelowNormal', 'Normal')]
    [string]$Priority = 'Idle',

    [ValidateSet('Hidden', 'Current')]
    [string]$Desktop = 'Hidden',

    [int]$TimeoutSec = 0,

    [switch]$NoThreadLimit,

    [switch]$PassThruSummary
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $WorkingDirectory) {
    $WorkingDirectory = $root
}
$WorkingDirectory = [System.IO.Path]::GetFullPath($WorkingDirectory)
if (-not $LogDirectory) {
    $LogDirectory = Join-Path $root 'target\hidden-runs'
}
$LogDirectory = [System.IO.Path]::GetFullPath($LogDirectory)
New-Item -ItemType Directory -Force -Path $LogDirectory | Out-Null

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
$safeName = $Name -replace '[^A-Za-z0-9_.-]', '_'
if (-not $safeName) { $safeName = 'run' }
$stdout = Join-Path $LogDirectory "$stamp-$safeName.out.log"
$stderr = Join-Path $LogDirectory "$stamp-$safeName.err.log"

function ConvertTo-WindowsCommandLineArgument {
    param([AllowEmptyString()][string]$Argument)
    if ($Argument.Length -eq 0) { return '""' }
    if ($Argument -notmatch '[\s"]') { return $Argument }

    $builder = [System.Text.StringBuilder]::new()
    [void]$builder.Append('"')
    $backslashes = 0
    foreach ($ch in $Argument.ToCharArray()) {
        if ($ch -eq '\') {
            $backslashes++
            continue
        }
        if ($ch -eq '"') {
            [void]$builder.Append(('\' * (($backslashes * 2) + 1)))
            [void]$builder.Append('"')
            $backslashes = 0
            continue
        }
        if ($backslashes -gt 0) {
            [void]$builder.Append(('\' * $backslashes))
            $backslashes = 0
        }
        [void]$builder.Append($ch)
    }
    if ($backslashes -gt 0) {
        [void]$builder.Append(('\' * ($backslashes * 2)))
    }
    [void]$builder.Append('"')
    return $builder.ToString()
}

$resolved = $FilePath
if (-not [System.IO.Path]::IsPathRooted($resolved)) {
    $command = Get-Command -Name $FilePath -CommandType Application -ErrorAction Stop
    $resolved = $command.Source
}

$commandLine = (ConvertTo-WindowsCommandLineArgument $resolved)
if ($Arguments.Count -gt 0) {
    $commandLine += ' ' + (($Arguments | ForEach-Object {
        ConvertTo-WindowsCommandLineArgument $_
    }) -join ' ')
}

if (-not $NoThreadLimit) {
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '1' }
    if (-not $env:RUST_TEST_THREADS) { $env:RUST_TEST_THREADS = '2' }
}

if (-not ('Y901HiddenDesktopWin32' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public sealed class Y901HiddenRunResult
{
    public int ExitCode;
    public bool TimedOut;
    public int ProcessId;
}

public static class Y901HiddenDesktopWin32
{
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct STARTUPINFO
    {
        public int cb;
        public string lpReserved;
        public string lpDesktop;
        public string lpTitle;
        public int dwX;
        public int dwY;
        public int dwXSize;
        public int dwYSize;
        public int dwXCountChars;
        public int dwYCountChars;
        public int dwFillAttribute;
        public int dwFlags;
        public short wShowWindow;
        public short cbReserved2;
        public IntPtr lpReserved2;
        public IntPtr hStdInput;
        public IntPtr hStdOutput;
        public IntPtr hStdError;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PROCESS_INFORMATION
    {
        public IntPtr hProcess;
        public IntPtr hThread;
        public int dwProcessId;
        public int dwThreadId;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct SECURITY_ATTRIBUTES
    {
        public int nLength;
        public IntPtr lpSecurityDescriptor;
        [MarshalAs(UnmanagedType.Bool)]
        public bool bInheritHandle;
    }

    private const uint DESKTOP_ALL_ACCESS = 0x000F01FF;
    private const uint GENERIC_READ = 0x80000000;
    private const uint GENERIC_WRITE = 0x40000000;
    private const uint FILE_SHARE_READ = 0x00000001;
    private const uint FILE_SHARE_WRITE = 0x00000002;
    private const uint CREATE_ALWAYS = 2;
    private const uint OPEN_EXISTING = 3;
    private const uint FILE_ATTRIBUTE_NORMAL = 0x00000080;
    private const uint CREATE_NO_WINDOW = 0x08000000;
    private const int STARTF_USESHOWWINDOW = 0x00000001;
    private const int STARTF_USESTDHANDLES = 0x00000100;
    private const uint IDLE_PRIORITY_CLASS = 0x00000040;
    private const uint BELOW_NORMAL_PRIORITY_CLASS = 0x00004000;
    private const uint NORMAL_PRIORITY_CLASS = 0x00000020;
    private const uint WAIT_OBJECT_0 = 0;
    private const uint WAIT_TIMEOUT = 0x00000102;
    private const uint INFINITE = 0xFFFFFFFF;
    private static readonly IntPtr INVALID_HANDLE_VALUE = new IntPtr(-1);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateDesktop(
        string lpszDesktop,
        IntPtr lpszDevice,
        IntPtr pDevMode,
        int dwFlags,
        uint dwDesiredAccess,
        IntPtr lpsa);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool CloseDesktop(IntPtr hDesktop);

    [DllImport("user32.dll")]
    private static extern IntPtr GetProcessWindowStation();

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool GetUserObjectInformation(
        IntPtr hObj,
        int nIndex,
        StringBuilder pvInfo,
        uint nLength,
        out uint lpnLengthNeeded);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateFile(
        string lpFileName,
        uint dwDesiredAccess,
        uint dwShareMode,
        ref SECURITY_ATTRIBUTES lpSecurityAttributes,
        uint dwCreationDisposition,
        uint dwFlagsAndAttributes,
        IntPtr hTemplateFile);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool CreateProcess(
        string lpApplicationName,
        StringBuilder lpCommandLine,
        IntPtr lpProcessAttributes,
        IntPtr lpThreadAttributes,
        bool bInheritHandles,
        uint dwCreationFlags,
        IntPtr lpEnvironment,
        string lpCurrentDirectory,
        ref STARTUPINFO lpStartupInfo,
        out PROCESS_INFORMATION lpProcessInformation);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetPriorityClass(IntPtr hProcess, uint dwPriorityClass);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint WaitForSingleObject(IntPtr hHandle, uint dwMilliseconds);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetExitCodeProcess(IntPtr hProcess, out uint lpExitCode);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool TerminateProcess(IntPtr hProcess, uint uExitCode);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr hObject);

    private static uint PriorityClass(string priority)
    {
        if (String.Equals(priority, "Idle", StringComparison.OrdinalIgnoreCase))
            return IDLE_PRIORITY_CLASS;
        if (String.Equals(priority, "BelowNormal", StringComparison.OrdinalIgnoreCase))
            return BELOW_NORMAL_PRIORITY_CLASS;
        return NORMAL_PRIORITY_CLASS;
    }

    private static string CurrentWindowStationName()
    {
        IntPtr station = GetProcessWindowStation();
        if (station == IntPtr.Zero)
            throw new Win32Exception(Marshal.GetLastWin32Error(), "GetProcessWindowStation failed");
        StringBuilder name = new StringBuilder(256);
        uint needed;
        if (!GetUserObjectInformation(station, 2, name, 256, out needed))
            throw new Win32Exception(Marshal.GetLastWin32Error(), "GetUserObjectInformation failed");
        return name.ToString();
    }

    public static Y901HiddenRunResult Run(
        string desktopName,
        string applicationName,
        string commandLine,
        string workingDirectory,
        string stdoutPath,
        string stderrPath,
        string priority,
        int timeoutMs)
    {
        IntPtr desktop = IntPtr.Zero;
        IntPtr stdoutHandle = IntPtr.Zero;
        IntPtr stderrHandle = IntPtr.Zero;
        IntPtr stdinHandle = IntPtr.Zero;
        PROCESS_INFORMATION process = new PROCESS_INFORMATION();
        bool processCreated = false;
        Y901HiddenRunResult result = new Y901HiddenRunResult();
        try
        {
            if (!String.IsNullOrEmpty(desktopName))
            {
                desktop = CreateDesktop(
                    desktopName,
                    IntPtr.Zero,
                    IntPtr.Zero,
                    0,
                    DESKTOP_ALL_ACCESS,
                    IntPtr.Zero);
                if (desktop == IntPtr.Zero)
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktop failed");
            }

            SECURITY_ATTRIBUTES security = new SECURITY_ATTRIBUTES();
            security.nLength = Marshal.SizeOf(typeof(SECURITY_ATTRIBUTES));
            security.bInheritHandle = true;

            stdoutHandle = CreateFile(
                stdoutPath,
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ref security,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                IntPtr.Zero);
            if (stdoutHandle == INVALID_HANDLE_VALUE)
                throw new Win32Exception(Marshal.GetLastWin32Error(), "cannot create stdout log");

            stderrHandle = CreateFile(
                stderrPath,
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ref security,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                IntPtr.Zero);
            if (stderrHandle == INVALID_HANDLE_VALUE)
                throw new Win32Exception(Marshal.GetLastWin32Error(), "cannot create stderr log");

            stdinHandle = CreateFile(
                "NUL",
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ref security,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                IntPtr.Zero);
            if (stdinHandle == INVALID_HANDLE_VALUE)
                throw new Win32Exception(Marshal.GetLastWin32Error(), "cannot open NUL for stdin");

            STARTUPINFO startup = new STARTUPINFO();
            startup.cb = Marshal.SizeOf(typeof(STARTUPINFO));
            startup.lpDesktop = String.IsNullOrEmpty(desktopName)
                ? null
                : CurrentWindowStationName() + "\\" + desktopName;
            startup.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
            startup.wShowWindow = 0;
            startup.hStdInput = stdinHandle;
            startup.hStdOutput = stdoutHandle;
            startup.hStdError = stderrHandle;

            processCreated = CreateProcess(
                applicationName,
                new StringBuilder(commandLine),
                IntPtr.Zero,
                IntPtr.Zero,
                true,
                CREATE_NO_WINDOW,
                IntPtr.Zero,
                workingDirectory,
                ref startup,
                out process);
            if (!processCreated)
                throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateProcess failed");

            result.ProcessId = process.dwProcessId;
            uint priorityClass = PriorityClass(priority);
            if (priorityClass != 0 && !SetPriorityClass(process.hProcess, priorityClass))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "SetPriorityClass failed");

            uint wait;
            if (timeoutMs > 0)
                wait = WaitForSingleObject(process.hProcess, (uint)timeoutMs);
            else
                wait = WaitForSingleObject(process.hProcess, INFINITE);

            if (wait == WAIT_TIMEOUT)
            {
                result.TimedOut = true;
                TerminateProcess(process.hProcess, 124);
                WaitForSingleObject(process.hProcess, 5000);
            }
            else if (wait != WAIT_OBJECT_0)
            {
                throw new Win32Exception(Marshal.GetLastWin32Error(), "WaitForSingleObject failed");
            }

            uint exitCode;
            if (!GetExitCodeProcess(process.hProcess, out exitCode))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "GetExitCodeProcess failed");
            result.ExitCode = result.TimedOut ? 124 : (int)exitCode;
            return result;
        }
        finally
        {
            if (processCreated)
            {
                if (process.hThread != IntPtr.Zero) CloseHandle(process.hThread);
                if (process.hProcess != IntPtr.Zero) CloseHandle(process.hProcess);
            }
            if (stdinHandle != IntPtr.Zero && stdinHandle != INVALID_HANDLE_VALUE) CloseHandle(stdinHandle);
            if (stdoutHandle != IntPtr.Zero && stdoutHandle != INVALID_HANDLE_VALUE) CloseHandle(stdoutHandle);
            if (stderrHandle != IntPtr.Zero && stderrHandle != INVALID_HANDLE_VALUE) CloseHandle(stderrHandle);
            if (desktop != IntPtr.Zero) CloseDesktop(desktop);
        }
    }
}
'@
}

$desktopName = if ($Desktop -eq 'Hidden') { "Y901-$safeName-$PID-$stamp" } else { $null }
$timeoutMs = if ($TimeoutSec -gt 0) { $TimeoutSec * 1000 } else { 0 }

# Windows PowerShell 5.1 与 PowerShell 7 共用 `powershell.exe` 时，父进程的
# PSModulePath 里可能含有 v7 模块目录。直接 CreateProcess 继承后，5.1 会优先
# 尝试加载不兼容的 `Microsoft.PowerShell.Utility`，结果连 `Get-FileHash` 这类
# 内置 cmdlet 都"不存在"（普通 pwsh 启动子进程时会自行清洗该变量）。
# 隐藏桌面路径绕过这层清洗，因此这里显式给 5.1 子进程标准模块目录。
$savedPsModulePath = $env:PSModulePath
$restorePsModulePath = $false
if ([System.IO.Path]::GetFileName($resolved) -ieq 'powershell.exe') {
    $documents = [Environment]::GetFolderPath([Environment+SpecialFolder]::MyDocuments)
    $windowsPowerShellModules = @(
        (Join-Path $documents 'WindowsPowerShell\Modules'),
        (Join-Path $env:ProgramFiles 'WindowsPowerShell\Modules'),
        (Join-Path $env:SystemRoot 'system32\WindowsPowerShell\v1.0\Modules')
    ) | Where-Object { Test-Path -LiteralPath $_ }
    $env:PSModulePath = $windowsPowerShellModules -join ';'
    $restorePsModulePath = $true
}

try {
    try {
        $result = [Y901HiddenDesktopWin32]::Run(
            $desktopName,
            $resolved,
            $commandLine,
            $WorkingDirectory,
            $stdout,
            $stderr,
            $Priority,
            $timeoutMs)
    } catch {
        $message = $_.Exception.ToString()
        [System.IO.File]::WriteAllText($stderr, $message, [System.Text.UTF8Encoding]::new($false))
        Write-Host "[hidden] FAIL: $message"
        Write-Host "[hidden] stderr=$stderr"
        exit 1
    }
} finally {
    if ($restorePsModulePath) {
        $env:PSModulePath = $savedPsModulePath
    }
}

if ($result.TimedOut) {
    try { & taskkill.exe /PID $result.ProcessId /T /F 2>&1 | Out-Null } catch {}
}

$summary = [pscustomobject]@{
    ExitCode = $result.ExitCode
    TimedOut = $result.TimedOut
    Priority = $Priority
    Desktop = if ($Desktop -eq 'Hidden') { "hidden:$desktopName" } else { 'current' }
    Stdout = $stdout
    Stderr = $stderr
}

Write-Host "[hidden] exit=$($result.ExitCode) timedOut=$($result.TimedOut) priority=$Priority desktop=$($summary.Desktop)"
Write-Host "[hidden] stdout=$stdout"
Write-Host "[hidden] stderr=$stderr"
if (Test-Path -LiteralPath $stdout) {
    Get-Content -LiteralPath $stdout -Tail 8 | ForEach-Object { Write-Host "[out] $_" }
}
if (Test-Path -LiteralPath $stderr) {
    Get-Content -LiteralPath $stderr -Tail 8 | ForEach-Object { Write-Host "[err] $_" }
}

if ($PassThruSummary) {
    $summary
}
exit $result.ExitCode
