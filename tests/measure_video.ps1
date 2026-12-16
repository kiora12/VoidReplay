# PowerShell 7. Captures a synthetic 1920x1080 window with silent test audio.
param([string]$Bin = (Join-Path $PSScriptRoot '../dist'),
      [string]$Output = (Join-Path $PSScriptRoot '../build/video'),
      [switch]$Long)
$ErrorActionPreference='Stop'
$recorder=(Resolve-Path -LiteralPath (Join-Path $Bin 'VoidReplay.exe')).Path
$series=(New-Item -ItemType Directory -Path (Join-Path $Output (Get-Date -Format 'yyyyMMdd-HHmmss')) -Force).FullName
"Test in $series"
& (Join-Path $PSScriptRoot 'build-fixture.cmd') $series
if ($LASTEXITCODE -ne 0) {throw 'fixture build failed'}
$fx=Join-Path $series 'fixture.exe'
$envOld=$env:VOIDREPLAY_BENCH_1080
try {
    $env:VOIDREPLAY_BENCH_1080='1'
    $seconds=if($Long){'109'}else{'64'}
    $f=Start-Process -FilePath $fx -WindowStyle Hidden -ArgumentList $seconds -PassThru
} finally {
    $env:VOIDREPLAY_BENCH_1080=$envOld
}
Start-Sleep -Milliseconds 780
$idx=0
$modes=if($Long){'fast60-long'}else{@('bench-p4','bench-p2','bench-p2','bench-p4')}
foreach($mode in $modes){
    $idx++
    if ($f.HasExited) {throw 'no test window'}
    $d=(New-Item (Join-Path $series "$idx-$mode") -ItemType Directory).FullName
    $watch=[Diagnostics.Stopwatch]::StartNew()
    $e=Start-Process -FilePath $recorder -WindowStyle Hidden -ArgumentList ('--test-fixture "{0}" {1} {2}' -f $d,$f.Id,$mode) -PassThru
    if(!$Long){
        Start-Sleep -Milliseconds 1800
        $prev=@{}
        $rows=while(!$e.HasExited -and $watch.ElapsedMilliseconds -lt 12100){
            $stats=Get-CimInstance -ClassName Win32_PerfRawData_GPUPerformanceCounters_GPUEngine -Filter "Name LIKE 'pid_$($e.Id)_%'"
            $pct=@{'3D'=0.0; VideoEncode=0.0; Copy=0.0}
            $interval=0
            foreach($s in $stats){
                if(!$s.Name.StartsWith("pid_$($e.Id)_")){continue}
                $key=$s.Name.Split('_')[-1]
                if(!$pct.ContainsKey($key)){continue}
                $p=$prev[$s.Name]
                if($p -and $s.Timestamp_Sys100NS -gt $p.Timestamp_Sys100NS){
                    $interval=$s.Timestamp_Sys100NS-$p.Timestamp_Sys100NS
                    $pct[$key]+=100.0*($s.RunningTime-$p.RunningTime)/$interval
                }
                $prev[$s.Name]=$s
            }
            if($interval -gt 0){
                $videoClock=nvidia-smi -i 0 --query-gpu=clocks.current.video --format=csv,noheader,nounits
                [pscustomobject]@{spec=$mode;t=$watch.ElapsedMilliseconds;dt=$interval;video=[int]$videoClock;VideoEncode=$pct.VideoEncode;'3D'=$pct['3D'];Copy=$pct.Copy}
            }
            Start-Sleep -Milliseconds 550
        }
        if(@($rows).Count -lt 6 -or ($rows|Measure-Object -Property VideoEncode -Sum).Sum -le 0){throw 'insufficient VideoEncode samples'}
        $rows|Export-Csv "$d/gpu.csv"
        "$idx $mode encode=$(($rows|Measure-Object -Property VideoEncode -Average).Average)"
    }
    if(!$e.WaitForExit(119000) -or $e.ExitCode -ne 0){throw "VOID exit $($e.ExitCode)"}
    Get-Content "$d/.void-test/void.log" -Encoding UTF8|Select-String 'NVENC |TEST ' |ForEach-Object {$_.Line}
    if($Long){
        python (Join-Path $PSScriptRoot 'check_long.py') $d $Bin |Tee-Object -FilePath "$d/long.json"
        if ($LASTEXITCODE -ne 0) {throw 'long replay check failed'}
    }
}
if(!$f.WaitForExit(13000) -or $f.ExitCode -ne 0){throw "fixture exit $($f.ExitCode)"}
