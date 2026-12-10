# Samples the load of a Windows CI runner every 2 s until the job ends (issue #349).
#
# Tests that start a process (python plugins, the gateway) sometimes stall for 10 to 35 s
# on the Windows runner: every such test in the same window, while the same tests next to
# the same CPU and file heavy tests pass in 1 s in other runs. This log tells what the
# machine was doing in that window: CPU, run queue, memory, paging, disk queue and the
# processes that used the most CPU (MsMpEng is Defender, TiWorker Windows Update).
#
# Usage: scripts/windows-load-sampler.ps1 -Out <file>. It runs until it is stopped.
param([Parameter(Mandatory = $true)][string]$Out)

$counters = @(
    '\Processor(_Total)\% Processor Time',
    '\System\Processor Queue Length',
    '\Memory\Available MBytes',
    '\Memory\Pages/sec',
    '\PhysicalDisk(_Total)\Current Disk Queue Length',
    '\PhysicalDisk(_Total)\% Disk Time',
    '\Process(*)\% Processor Time'
)

while ($true) {
    try {
        # A process that exits during the 2 s leaves an invalid sample, and with -ErrorAction Stop
        # Get-Counter throws away the whole set (half the samples of the first CI run). The
        # invalid ones are dropped instead.
        $sample = (Get-Counter -Counter $counters -SampleInterval 2 -MaxSamples 1 -ErrorAction SilentlyContinue).CounterSamples |
            Where-Object { $_.Status -eq 0 }
        if (-not $sample) { throw 'no valid counter sample' }
        $value = { param($name) ($sample | Where-Object { $_.Path -like "*$name" } | Select-Object -First 1).CookedValue }
        $top = $sample |
            Where-Object { $_.Path -like '*\process(*)\% processor time' -and $_.InstanceName -notin @('_total', 'idle') } |
            Sort-Object CookedValue -Descending | Select-Object -First 6 |
            ForEach-Object { '{0}={1:N0}' -f $_.InstanceName, $_.CookedValue }
        $line = '{0} cpu={1:N0}% runq={2:N0} availMB={3:N0} pages/s={4:N0} diskq={5:N1} disk={6:N0}% top: {7}' -f `
            (Get-Date).ToUniversalTime().ToString('HH:mm:ss.fff'),
            (& $value '\processor(_total)\% processor time'),
            (& $value '\system\processor queue length'),
            (& $value '\memory\available mbytes'),
            (& $value '\memory\pages/sec'),
            (& $value '\physicaldisk(_total)\current disk queue length'),
            (& $value '\physicaldisk(_total)\% disk time'),
            ($top -join ' ')
    } catch {
        $line = '{0} sample failed: {1}' -f (Get-Date).ToUniversalTime().ToString('HH:mm:ss.fff'), $_.Exception.Message
        Start-Sleep -Seconds 2
    }
    Add-Content -Path $Out -Value $line
}
