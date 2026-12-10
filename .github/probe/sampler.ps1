# Temporary probe for issue 349: what the Windows runner does while the tests run.
param([string]$Out)
$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force $Out | Out-Null
& {
  "== defender"
  try { Get-MpComputerStatus | Select-Object AMServiceEnabled,AntivirusEnabled,RealTimeProtectionEnabled,OnAccessProtectionEnabled,BehaviorMonitorEnabled,IoavProtectionEnabled | Format-List | Out-String } catch { "Get-MpComputerStatus: $_" }
  try { Get-MpPreference | Select-Object DisableRealtimeMonitoring,ExclusionPath,ExclusionProcess,ScanAvgCPULoadFactor | Format-List | Out-String } catch { "Get-MpPreference: $_" }
  "== machine"
  Get-CimInstance Win32_ComputerSystem | Select-Object NumberOfLogicalProcessors,TotalPhysicalMemory | Format-List | Out-String
  Get-CimInstance Win32_PageFileUsage | Format-List | Out-String
  Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,BuildNumber | Format-List | Out-String
  "== volumes"
  Get-Volume | Format-Table -AutoSize | Out-String
  Get-PhysicalDisk | Select-Object DeviceId,FriendlyName,MediaType,BusType,Size | Format-Table -AutoSize | Out-String
  "TEMP=$env:TEMP"
  "PATH=$env:PATH"
  (Get-Command python3 -All | ForEach-Object Source) -join ' | '
  (Get-Command node -All | ForEach-Object Source) -join ' | '
} *> "$Out\facts.txt"

@'
\Processor(_Total)\% Processor Time
\Processor(_Total)\% Privileged Time
\System\Processor Queue Length
\System\Processes
\System\Context Switches/sec
\Memory\Available MBytes
\Memory\Pages/sec
\Memory\Page Faults/sec
\Memory\Committed Bytes
\Memory\Commit Limit
\Memory\Modified Page List Bytes
\Memory\Cache Bytes
\PhysicalDisk(*)\Avg. Disk Queue Length
\PhysicalDisk(*)\Disk Read Bytes/sec
\PhysicalDisk(*)\Disk Write Bytes/sec
\PhysicalDisk(*)\% Idle Time
\PhysicalDisk(*)\Avg. Disk sec/Transfer
\Process(MsMpEng)\% Processor Time
\Process(MsMpEng)\IO Data Bytes/sec
'@ | Set-Content -Encoding ascii "$Out\counters.txt"
Start-Process typeperf -ArgumentList @('-cf', "$Out\counters.txt", '-si', '1', '-f', 'CSV', '-o', "$Out\perf.csv", '-y') -WindowStyle Hidden

# Every process every 2 s: CPU times, memory, I/O totals and the start of its command line.
$procs = {
  param($Out)
  while ($true) {
    $t = [DateTime]::UtcNow.ToString('HH:mm:ss.fff')
    try {
      $rows = Get-CimInstance Win32_Process | ForEach-Object {
        $c = [string]$_.CommandLine
        if ($c.Length -gt 200) { $c = $c.Substring(0, 200) }
        '{0}|{1}|{2}|{3}|{4}|{5}|{6}|{7}|{8}|{9}' -f $_.ProcessId, $_.ParentProcessId, $_.Name, $_.KernelModeTime, $_.UserModeTime, $_.WorkingSetSize, $_.PrivatePageCount, $_.ReadTransferCount, $_.WriteTransferCount, $c
      }
      Add-Content -Path "$Out\procs.txt" -Value (@("@ $t") + $rows)
    } catch { Add-Content -Path "$Out\procs.txt" -Value "@ $t error $_" }
    Start-Sleep -Milliseconds 1500
  }
}
Start-Process pwsh -ArgumentList @('-NoProfile', '-Command', "& { $procs } '$Out'") -WindowStyle Hidden

# The canary, every 2 s: how long a python that imports the standard library takes (stdin closed),
# how long `cmd /c exit` takes, and how long a small synced write takes on C: (TEMP) and on D:.
$canary = {
  param($Out)
  function Sync-Write($path) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    try {
      $f = [IO.File]::Open($path, 'Create', 'Write', 'None')
      $b = New-Object byte[] 4096
      $f.Write($b, 0, $b.Length); $f.Flush($true); $f.Dispose()
    } catch { return -1 }
    $sw.ElapsedMilliseconds
  }
  function Run($exe, $argv) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    try {
      $i = New-Object Diagnostics.ProcessStartInfo
      $i.FileName = $exe; $i.Arguments = $argv; $i.UseShellExecute = $false; $i.CreateNoWindow = $true
      $i.RedirectStandardInput = $true; $i.RedirectStandardOutput = $true
      $p = [Diagnostics.Process]::Start($i)
      $p.StandardInput.Close()
      $null = $p.StandardOutput.ReadToEnd()
      $p.WaitForExit()
    } catch { return -1 }
    $sw.ElapsedMilliseconds
  }
  $d = if (Test-Path 'D:\') { 'D:\a\_temp' } else { $env:RUNNER_TEMP }
  while ($true) {
    $t = [DateTime]::UtcNow.ToString('HH:mm:ss.fff')
    $py = Run 'python3' '-I -S -c "import io, json, sys, traceback; print(1)"'
    $pyv = Run 'python3' '--version'
    $node = Run 'node' '-e "process.stdout.write(String(1))"'
    $cmd = Run 'cmd' '/c exit'
    $c = Sync-Write (Join-Path $env:TEMP "probe-canary-$PID.bin")
    $dd = Sync-Write (Join-Path $d "probe-canary-$PID.bin")
    Add-Content -Path "$Out\canary.txt" -Value "$t python=$py pyversion=$pyv node=$node cmd=$cmd syncC=$c syncD=$dd"
    Start-Sleep -Milliseconds 1000
  }
}
Start-Process pwsh -ArgumentList @('-NoProfile', '-Command', "& { $canary } '$Out'") -WindowStyle Hidden
"sampler started"
