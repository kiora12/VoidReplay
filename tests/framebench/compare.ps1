# PowerShell 7, Windows SDK, MSVC x64, NVIDIA GPU and Python 3.10+.
# Uncapped synthetic GPU load for about 90 s. Captures only fixture.exe.
param([string]$Bin = (Join-Path $PSScriptRoot '../../dist'),
      [string]$Output = (Join-Path $PSScriptRoot '../../build/bench'))
$ErrorActionPreference='Stop'
$fx=Join-Path $PSScriptRoot 'fixture.exe'
$recorder=(Resolve-Path -LiteralPath (Join-Path $Bin 'VoidReplay.exe')).Path
Get-Command nvidia-smi,python -ErrorAction Stop | Out-Null
& (Join-Path $PSScriptRoot 'build.cmd')
if ($LASTEXITCODE -ne 0) {throw 'fixture build failed'}
$series=Join-Path $Output ("series-"+(Get-Date -Format 'yyyyMMdd-HHmmss'))
$series=(New-Item $series -ItemType Directory -Force).FullName
"Tests in $series"
$idx=0
foreach($mode in @("off","bench-p4","bench-p2","bench-p2","bench-p4","off")){
  $idx+=1
  $d=Join-Path $series "$idx-$mode"
  New-Item $d -ItemType Directory -Force | Out-Null
  $csv=Join-Path $d "frames.csv"
  $watch=[Diagnostics.Stopwatch]::StartNew()
  $f=Start-Process -FilePath $fx -WindowStyle Hidden -ArgumentList ('15 "{0}" 72' -f $csv) -PassThru
  Start-Sleep -Milliseconds 780
  $e=$null
  if($mode -ne 'off'){
      $e=Start-Process -FilePath $recorder -WindowStyle Hidden -ArgumentList ('--test-fixture "{0}" {1} {2}' -f $d,$f.Id,$mode) -PassThru
  }
  $samples=while(!$f.HasExited -and $watch.ElapsedMilliseconds -lt 14600){
    $info=(nvidia-smi -i 0 --query-gpu=temperature.gpu,clocks.current.video,clocks.current.graphics,power.draw,utilization.gpu,utilization.encoder,pstate --format=csv,noheader,nounits).Split(',').Trim()
    if([int]$info[0] -gt 83){if(!$f.HasExited -and $f.Path -eq $fx){Stop-Process -Id $f.Id};throw 'thermal stop'}
    [pscustomobject]@{t=$watch.ElapsedMilliseconds;temp=$info[0];video=$info[1];graphics=$info[2];power=$info[3];gpu=$info[4];enc=$info[5];pstate=$info[6]}
    Start-Sleep -Milliseconds 985
  }
  $samples|Export-Csv "$d/card.csv"
  if(!$f.WaitForExit(5500) -or $f.ExitCode -ne 0){throw "fixture exit $($f.ExitCode)"}
  if($e){
    if(!$e.WaitForExit(5000)){throw 'recorder timeout'}
    Get-Content "$d/.void-test/void.log" -Encoding UTF8|Select-String 'NVENC |TEST |ошибка' |ForEach-Object {$_.Line}
    if($e.ExitCode -ne 0){throw "VOID exit $($e.ExitCode)"}
  }
  $data=@(Import-Csv $csv|Where-Object { [int]$_.elapsed_us -ge 3000000 -and [int]$_.elapsed_us -lt 13000000})
  $durations=@($data|ForEach-Object {[double]$_.frame_us}|Sort-Object)
  "$idx $mode frames=$($data.Count) p99=$($durations[([math]::Ceiling($durations.Count*0.99)-1)]) us" | Tee-Object -FilePath "$series/log.txt" -Append
}

$report = python (Join-Path $PSScriptRoot 'analyze.py') $series
if ($LASTEXITCODE -ne 0) {throw 'failed to analyze samples'}
$report | Tee-Object -FilePath "$series/summary.json"
