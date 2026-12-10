param([string]$Out)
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
