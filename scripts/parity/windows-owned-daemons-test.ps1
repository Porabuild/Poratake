$ErrorActionPreference = 'Stop'

Add-Type @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class PoratakeSuspendedProcess {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct StartupInfo {
        public int Size;
        public string Reserved, Desktop, Title;
        public int X, Y, Width, Height, CountX, CountY, Fill, Flags;
        public short ShowWindow, ReservedSize;
        public IntPtr ReservedData, Input, Output, Error;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct ProcessInformation { public IntPtr Process, Thread; public int ProcessId, ThreadId; }

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool CreateProcessW(string application, IntPtr command, IntPtr process, IntPtr thread, bool inherit, uint flags, IntPtr environment, string directory, ref StartupInfo startup, out ProcessInformation information);

    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);

    public static int Start(string path) {
        var startup = new StartupInfo { Size = Marshal.SizeOf<StartupInfo>() };
        if (!CreateProcessW(path, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, false, 0x08000004, IntPtr.Zero, null, ref startup, out var information)) throw new Win32Exception(Marshal.GetLastWin32Error());
        CloseHandle(information.Thread);
        CloseHandle(information.Process);
        return information.ProcessId;
    }
}
'@

function Assert-That([bool]$condition, [string]$expectation) {
    if (-not $condition) { throw "Failed: $expectation. $($script:unsafeProfileReasons -join ' ')" }
    Write-Host "ok: $expectation"
}

function Start-SuspendedDaemon {
    $process = Get-Process -Id ([PoratakeSuspendedProcess]::Start($script:daemonPath))
    $null = $process.Handle
    $script:started.Add($process)
    return $process
}

function Reset-OwnedDaemons {
    . (Join-Path $PSScriptRoot 'windows-owned-daemons.ps1')
    $script:ownedDaemons = $ownedDaemons
    $script:safeToDeleteProfile = $safeToDeleteProfile
    $script:unsafeProfileReasons = $unsafeProfileReasons
}

. (Join-Path $PSScriptRoot 'windows-owned-daemons.ps1')
$started = [System.Collections.Generic.List[System.Diagnostics.Process]]::new()
$testRoot = Join-Path ([System.IO.Path]::GetTempPath()) "poratake-owned-daemons-$([guid]::NewGuid().ToString('N'))"
$daemonPath = Join-Path $testRoot 'poratake-daemon.exe'
$null = New-Item -ItemType Directory -Path $testRoot
try {
    Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32\cmd.exe') -Destination $daemonPath
    $daemonPath = (Get-Item -LiteralPath $daemonPath).FullName
    $daemonCandidates = @($daemonPath)
    $testProcess = Get-Process -Id $PID

    $starting = Start-SuspendedDaemon
    Assert-That (-not $starting.MainModule.FileName) 'a daemon that is still starting has no main module'
    Capture-OwnedDaemonChildren $testProcess
    Assert-That ($safeToDeleteProfile -and $ownedDaemons.Count -eq 1 -and $ownedDaemons[0].ProcessId -eq $starting.Id) 'a daemon that is still starting is owned'
    Assert-That (Stop-OwnedDaemon $ownedDaemons[0]) 'an owned daemon is stopped'
    Assert-That ($starting.HasExited -and $safeToDeleteProfile) 'stopping an owned daemon keeps the profile removable'
    Assert-That (Stop-OwnedDaemon $ownedDaemons[0]) 'a daemon that already exited counts as stopped'

    Reset-OwnedDaemons
    Add-OwnedDaemon @{ ProcessId = $starting.Id; ParentProcessId = $PID; CreationDate = [datetime]::Now }
    Assert-That ($safeToDeleteProfile -and $ownedDaemons.Count -eq 0) 'a daemon that exited before it was identified is ignored'

    $foreign = Start-SuspendedDaemon
    $daemonCandidates = @('C:\another\poratake-daemon.exe')
    Capture-OwnedDaemonChildren $testProcess
    Assert-That (-not $safeToDeleteProfile -and $ownedDaemons.Count -eq 0 -and $unsafeProfileReasons[0].Contains($daemonPath)) 'a daemon from another path is refused with its path'

    Reset-OwnedDaemons
    $mismatched = @{ Process = $foreign; ProcessId = $foreign.Id; ParentProcessId = $PID; StartTime = $foreign.StartTime.AddMinutes(-1); ImagePath = $daemonPath }
    Assert-That (-not (Stop-OwnedDaemon $mismatched)) 'a daemon that no longer matches its launch is not stopped'
    Assert-That (-not $foreign.HasExited -and -not $safeToDeleteProfile -and $unsafeProfileReasons.Count -eq 1) 'a refused daemon keeps running and records why'
} finally {
    foreach ($process in $started) {
        if (-not $process.HasExited) { $process.Kill() }
        $process.WaitForExit()
        $process.Dispose()
    }
    Remove-Item -LiteralPath $testRoot -Recurse -Force
}
