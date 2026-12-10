param([string]$Out)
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
$d = $env:RUNNER_TEMP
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
