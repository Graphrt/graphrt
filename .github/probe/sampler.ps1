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

Start-Process pwsh -ArgumentList @('-NoProfile', '-File', "$PSScriptRoot\procs.ps1", '-Out', $Out) -WindowStyle Hidden
Start-Process pwsh -ArgumentList @('-NoProfile', '-File', "$PSScriptRoot\canary.ps1", '-Out', $Out) -WindowStyle Hidden
Start-Sleep -Seconds 8
Get-ChildItem $Out | Format-Table Name, Length | Out-String
Get-Content "$Out\canary.txt" -ErrorAction SilentlyContinue | Select-Object -Last 3
"sampler started"
