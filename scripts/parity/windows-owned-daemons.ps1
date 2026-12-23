Add-Type @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class PoratakeProcessImage {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool QueryFullProcessImageNameW(IntPtr process, uint flags, StringBuilder path, ref uint length);

    public static string Path(IntPtr process) {
        var path = new StringBuilder(32768);
        var length = (uint)path.Capacity;
        if (!QueryFullProcessImageNameW(process, 0, path, ref length)) throw new Win32Exception(Marshal.GetLastWin32Error());
        return path.ToString();
    }
}
'@

$ownedDaemons = [System.Collections.Generic.List[object]]::new()
$safeToDeleteProfile = $true
$unsafeProfileReasons = [System.Collections.Generic.List[string]]::new()

function Deny-ProfileCleanup([string]$reason) {
    $script:safeToDeleteProfile = $false
    $script:unsafeProfileReasons.Add($reason)
}

function Get-ProcessImagePath([System.Diagnostics.Process]$process) {
    return [System.IO.Path]::GetFullPath([PoratakeProcessImage]::Path($process.Handle))
}

function Add-OwnedDaemon($child) {
    $process = Get-Process -Id $child.ProcessId -ErrorAction SilentlyContinue
    if (-not $process) { return }
    try {
        $imagePath = Get-ProcessImagePath $process
        $created = [datetime]$child.CreationDate
        if ($imagePath -notin $script:daemonCandidates -or [Math]::Abs(($process.StartTime - $created).TotalSeconds) -gt 1) {
            Deny-ProfileCleanup "Daemon $($child.ProcessId) did not match its launch: $imagePath."
            return
        }
        $script:ownedDaemons.Add(@{
            Process = $process
            ProcessId = [int]$child.ProcessId
            StartTime = $process.StartTime
            ImagePath = $imagePath
            ParentProcessId = [int]$child.ParentProcessId
        })
    } catch {
        if ($process.WaitForExit(5000)) { return }
        Deny-ProfileCleanup "Could not identify daemon $($child.ProcessId): $_"
    }
}

function Capture-OwnedDaemonChildren([System.Diagnostics.Process]$parentApplication) {
    if (-not $parentApplication) { $parentApplication = $script:application }
    if (-not $parentApplication) { return }
    try {
        $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($parentApplication.Id)" -ErrorAction Stop)
    } catch {
        Deny-ProfileCleanup "Could not list the children of app $($parentApplication.Id): $_"
        return
    }
    foreach ($child in $children) {
        if ($child.Name -ne 'poratake-daemon.exe') { continue }
        if ($script:ownedDaemons.ProcessId -contains [int]$child.ProcessId) { continue }
        Add-OwnedDaemon $child
    }
}

function Test-OwnedDaemonIdentity($owned) {
    $identity = Get-CimInstance Win32_Process -Filter "ProcessId = $($owned.ProcessId)" -ErrorAction Stop
    if (-not $identity) { return $false }
    if ($identity.Name -ne 'poratake-daemon.exe' -or [int]$identity.ParentProcessId -ne $owned.ParentProcessId) { return $false }
    if ((Get-ProcessImagePath $owned.Process) -ine $owned.ImagePath -or $owned.Process.StartTime -ne $owned.StartTime) { return $false }
    return [Math]::Abs(($owned.StartTime - [datetime]$identity.CreationDate).TotalSeconds) -le 1
}

function Stop-OwnedDaemon($owned) {
    $process = $owned.Process
    if ($process.WaitForExit(5000)) { return $true }
    $failure = "Daemon $($owned.ProcessId) no longer matched its launch."
    try {
        if (Test-OwnedDaemonIdentity $owned) {
            $failure = "Daemon $($owned.ProcessId) did not exit after it was stopped."
            $process.Kill()
        }
    } catch {
        $failure = "Could not stop daemon $($owned.ProcessId): $_"
    }
    if ($process.WaitForExit(5000)) { return $true }
    Deny-ProfileCleanup $failure
    return $false
}
