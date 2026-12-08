param([switch] $Report)

if (-not ('RoveAcceptanceCpu' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class RoveAcceptanceCpu {
    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetSystemTimes(out long idle, out long kernel, out long user);

    public static long[] Snapshot() {
        if (!GetSystemTimes(out long idle, out long kernel, out long user)) {
            throw new Win32Exception(Marshal.GetLastWin32Error());
        }
        return new[] { idle, kernel, user };
    }
}
'@
}

function Get-RoveHostCpu {
    param([int] $Samples = 3)

    $previous = [RoveAcceptanceCpu]::Snapshot()
    for ($i = 0; $i -lt $Samples; $i++) {
        Start-Sleep -Seconds 1
        $now = [RoveAcceptanceCpu]::Snapshot()
        $idle = $now[0] - $previous[0]
        $total = ($now[1] - $previous[1]) + ($now[2] - $previous[2])
        if ($total -le 0 -or $idle -lt 0 -or $idle -gt $total) { throw 'Invalid Windows CPU time delta.' }
        [math]::Round(100.0 * ($total - $idle) / $total, 2)
        $previous = $now
    }
}

if ($Report) {
    [ordered]@{
        utc = [DateTimeOffset]::UtcNow
        systemTimesCpuPercent = @(Get-RoveHostCpu)
        wmiCpuPercent = @(Get-CimInstance Win32_Processor | ForEach-Object LoadPercentage)
    } | ConvertTo-Json -Depth 4
}
