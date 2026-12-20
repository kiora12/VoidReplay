#requires -Version 7.0
<#
  Measures only the new VOID process and its own WDDM engine instances.
  Run once per result directory. Fixture emits brief, quiet 1 kHz test pulses.
  The recorder must support --bench-player <output dir> <fixture PID> <local video>.
  This script never starts/stops a recording in a user's existing VOID instance.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Dir,
    [Parameter(Mandatory)][string]$Media,
    [ValidateSet('3','6')][string]$SourceIntervalMs = '6'
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$exePath = (Resolve-Path -LiteralPath $Exe).Path
$mediaPath = (Resolve-Path -LiteralPath $Media).Path
$folder = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Dir)
if ((Split-Path -Leaf $exePath) -notin 'VoidReplay.exe','void-replay.exe' -or
    [IO.Path]::GetExtension($mediaPath) -ne '.mp4' -or !(Test-Path -LiteralPath $mediaPath -PathType Leaf)) {
    throw 'Expected a VOID executable and a local test MP4.'
}
if ((Test-Path -LiteralPath $folder) -and @(Get-ChildItem -LiteralPath $folder -Force).Count) {
    throw 'Use an empty or new output directory.'
}
[void][IO.Directory]::CreateDirectory($folder)
$testBuild = Join-Path $folder 'fixture'
& (Join-Path $PSScriptRoot 'build-fixture.cmd') $testBuild
if ($LASTEXITCODE) {throw 'Cannot build test fixture.'}
$fixturePath = (Resolve-Path -LiteralPath (Join-Path $testBuild 'fixture.exe')).Path
$markers = Join-Path $folder 'phases.txt'
$trace = Join-Path $folder 'fixture-trace.csv'
$wanted = @('REPLAY','PANEL','OVERLAY','REPLAY2')
$processors = [Environment]::ProcessorCount
$drivers = @(Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion)
$engines = @('3D','VideoEncode','VideoDecode','Copy')
$fields = @('CPU','WorkingMiB','PrivateMiB','DedicatedMiB','SharedMiB') + $engines

if (!('VoidFixtureSize11' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class VoidFixtureSize11 {
    [StructLayout(LayoutKind.Sequential)] struct Rect {public int Left,Top,Right,Bottom;}
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out Rect r);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    public static bool IsSource(IntPtr h, uint pid) {
        return GetWindowThreadProcessId(h, out uint owner)!=0 && owner==pid && IsWindowVisible(h)
            && GetClientRect(h, out Rect r) && r.Right==1920 && r.Bottom==1080;
    }
}
'@
}
function Start-PlayerBenchChild([string]$Program, [string[]]$Arguments, [switch]$Pattern) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Program
    $start.WorkingDirectory = Split-Path -Parent $Program
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    foreach ($arg in $Arguments) { $start.ArgumentList.Add($arg) }
    if ($Pattern) {
        # This is the single, deliberately visible capture window. It shows
        # without activation, below existing windows, and writes trace on exit.
        $start.Environment['VOIDREPLAY_BENCH_1080'] = '1'
        $start.Environment['VOIDREPLAY_BENCH_SOUND'] = '1'
        $start.Environment['VOIDREPLAY_BENCH_STEP_MS'] = $SourceIntervalMs
        $start.Environment['VOIDREPLAY_FIXTURE_TRACE'] = $trace
    } else {
        $start.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    }
    [Diagnostics.Process]::Start($start)
}
function Get-PlayerBenchCounters([int]$ProcessId) {
    $set = @(Get-CimInstance -ClassName Win32_PerfRawData_GPUPerformanceCounters_GPUEngine -Filter "Name LIKE 'pid_$($ProcessId)_%'" |
        Where-Object { $_.Name.StartsWith("pid_$($ProcessId)_") })
    # There may also be a virtual graphics adapter. This machine has a
    # single NVIDIA GPU, identified by its VideoEncode hardware engine.
    $devices = @($set | ForEach-Object {
        if ($_.Name -match '^(.*_phys_\d+)_eng_\d+_engtype_VideoEncode$') { $Matches[1] }
    } | Sort-Object -Unique)
    if ($devices.Count -gt 1) { throw 'More than one hardware encoder adapter. Cannot isolate NVIDIA.' }
    if (!$devices.Count) {return}
    $device = $devices[0]
    $values = @{}
    foreach ($s in $set) {
        if ($s.Name.StartsWith($device + '_eng_')) { $values[$s.Name] = $s }
    }
    $mem = Get-CimInstance -ClassName Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory -Filter "Name='$device'"
    if (!$mem) { return }
    [pscustomobject]@{ Engines=$values; DedicatedMiB=$mem.DedicatedUsage / 1MB; SharedMiB=$mem.SharedUsage / 1MB }
}
function Get-PlayerBenchUtilization($Previous,$Current) {
    $totals = @{}
    foreach ($name in $Current.Engines.Keys) {
        $kind = $name.Split('_')[-1]
        if ($kind -notin $engines -or !$Previous.Engines.ContainsKey($name)) { continue }
        $a = $Previous.Engines[$name]
        $b = $Current.Engines[$name]
        # Both raw WDDM engine times and Timestamp_Sys100NS count 100 ns units.
        if ($b.Timestamp_Sys100NS -le $a.Timestamp_Sys100NS -or $b.RunningTime -lt $a.RunningTime) { continue }
        $v = 100.0 * ($b.RunningTime - $a.RunningTime) / ($b.Timestamp_Sys100NS - $a.Timestamp_Sys100NS)
        $totals[$kind] = [double]$totals[$kind] + $v
    }
    return $totals
}
function Get-PlayerBenchPhase {
    if (![IO.File]::Exists($markers)) {return ''}
    try {
        $stream = [IO.File]::Open($markers,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::ReadWrite)
        try {
            $reader = [IO.StreamReader]::new($stream)
            try { $lines = $reader.ReadToEnd() -split "\n" } finally {$reader.Dispose()}
        } finally { $stream.Dispose() }
    } catch [IO.IOException] {return ''}
    for ($i=$lines.Count-1; $i -ge 0; $i--) {
        $line = $lines[$i].Trim()
        if ($line -in $wanted -or $line -eq 'END') {return $line}
    }
    return ''
}
function Measure-PlayerBenchPhase([object[]]$Rows,[string]$Name) {
    if (!$Rows.Count) {throw "No samples for $Name."}
    $duration = ($Rows | Measure-Object -Property dt -Sum).Sum
    $result = [ordered]@{ phase=$Name; samples=$Rows.Count; seconds=[math]::Round($duration,3) }
    foreach ($metric in $fields) {
        $sum = 0.0
        foreach ($row in $Rows) { $sum += $row.$metric * $row.dt }
        $result[$metric] = [math]::Round($sum / $duration,3)
    }
    [pscustomobject]$result
}

# Initialize providers before timing the app. No previous app is targeted.
$null = Get-PlayerBenchCounters $PID
$null = Get-CimInstance -ClassName Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory -Filter "Name LIKE 'pid_$($PID)_%'"
$fixture = $null
$recorder = $null
$samples = [Collections.Generic.List[object]]::new()
$phaseStarts = [ordered]@{}
$appCode = $null
$fixtureCode = $null
try {
    $fixture = Start-PlayerBenchChild $fixturePath @('120') -Pattern
    $wait = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 100
        $fixture.Refresh()
        if ($fixture.HasExited -or $wait.Elapsed.TotalSeconds -gt 10) { throw 'Cannot start synthetic fixture.' }
    } until ($fixture.MainWindowTitle -eq 'VOID Test Pattern' -and
        [VoidFixtureSize11]::IsSource($fixture.MainWindowHandle,$fixture.Id))
    if ($fixture.Path -ne $fixturePath) {throw 'Unexpected fixture binary.'}
    $recorder = Start-PlayerBenchChild $exePath @('--bench-player',$folder,"$($fixture.Id)",$mediaPath)
    $measuredPid = $recorder.Id
    for ($i=0; $i -lt 25 -and !$recorder.HasExited -and !$recorder.Path; $i++) {Start-Sleep -Milliseconds 80; $recorder.Refresh()}
    if ($recorder.HasExited -or $recorder.Path -ne $exePath) {throw "Unexpected recorder binary $($recorder.Path) vs $exePath or exited: $($recorder.HasExited)"}
    Write-Host "Fixture PID $($fixture.Id) at 1920x1080. VOID PID $measuredPid. Output $folder"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $prev = $null
    $next = 0.0
    while (!$recorder.HasExited) {
        if ($clock.Elapsed.TotalSeconds -gt 95) {throw 'Recorder timed out.'}
        if ($fixture.HasExited) {throw 'Test pattern closed early.'}
        $phase = Get-PlayerBenchPhase
        if ($phase -eq 'END') { break }
        if (!$phase) { Start-Sleep -Milliseconds 100; continue }
        if (!$phaseStarts.Contains($phase)) {
            $phaseStarts[$phase] = $clock.Elapsed.TotalSeconds
            Write-Host ("{0}  t={1:N1} s" -f $phase,$phaseStarts[$phase])
            $prev = $null
            $next = $phaseStarts[$phase]
        }
        $counters = Get-PlayerBenchCounters $measuredPid
        $recorder.Refresh()
        if ($recorder.HasExited) {break}
        $now = $clock.Elapsed.TotalSeconds
        $cpu = $recorder.TotalProcessorTime.TotalSeconds
        if ($null -ne $prev -and $counters -and ($prev.phase -eq $phase) -and $phase -eq (Get-PlayerBenchPhase)) {
            $gpu = Get-PlayerBenchUtilization $prev.counters $counters
            $dt = $now - $prev.t
            $complete = $gpu.Count -eq $engines.Count
            $samples.Add([pscustomobject]@{
                phase=$phase; t=$now; dt=$dt; start=$prev.t; complete=$complete
                CPU=100.0 * ($cpu - $prev.cpu) / ($dt * $processors)
                WorkingMiB=$recorder.WorkingSet64 / 1MB; PrivateMiB=$recorder.PrivateMemorySize64 / 1MB
                DedicatedMiB=$counters.DedicatedMiB; SharedMiB=$counters.SharedMiB
                '3D'=$gpu['3D']; VideoEncode=$gpu['VideoEncode']; VideoDecode=$gpu['VideoDecode']; Copy=$gpu['Copy']
            })
        }
        $prev = if ($counters) { [pscustomobject]@{phase=$phase; t=$now; cpu=$cpu; counters=$counters} }
        $next += 0.5
        $delay = [int](1000 * ($next - $clock.Elapsed.TotalSeconds))
        if ($delay -gt 0) { Start-Sleep -Milliseconds $delay } else { $next = $clock.Elapsed.TotalSeconds }
    }
    $phaseStarts['END'] = $clock.Elapsed.TotalSeconds
    if (!$recorder.WaitForExit(15000)) {throw 'Recorder did not close after END.'}
    $appCode = $recorder.ExitCode
} finally {
    # Only the two child handles above may be closed. Leave all other VOID
    # instances, their recording state and their profile completely untouched.
    if ($null -ne $fixture) {
        if (!$fixture.HasExited) { [void]$fixture.CloseMainWindow() }
        if (!$fixture.WaitForExit(6000)) { $fixture.Kill(); [void]$fixture.WaitForExit(3000) }
        $fixtureCode = $fixture.ExitCode
        $fixture.Dispose()
    }
    if ($null -ne $recorder) {
        if (!$recorder.WaitForExit(10000)) { $recorder.Kill(); [void]$recorder.WaitForExit(3000) }
        $recorder.Dispose()
    }
    $samples | Export-Csv -LiteralPath (Join-Path $folder 'samples.csv')
}
if ($fixtureCode -ne 0 -or $appCode -ne 0 -or (Get-PlayerBenchPhase) -ne 'END') {
    throw "Invalid benchmark result. Fixture=$fixtureCode, recorder=$appCode. Check phases.txt and application logs."
}
if (!(Test-Path -LiteralPath $trace)) {throw 'Missing fixture trace.'}
$steady = [Collections.Generic.List[object]]::new()
$averages = [ordered]@{}
for ($i=0; $i -lt $wanted.Count; $i++) {
    $name = $wanted[$i]
    $after = if ($i -lt $wanted.Count-1) {$wanted[$i+1]} else {'END'}
    if (!$phaseStarts.Contains($name) -or !$phaseStarts.Contains($after)) {throw "No markers for $name"}
    # Keep whole counter intervals only. This avoids initial player startup,
    # the test export at the start of REPLAY2, and the next UI transition.
    $rows = @($samples | Where-Object {
        $_.phase -eq $name -and $_.complete -and $_.start -ge $phaseStarts[$name]+3 -and $_.t -le $phaseStarts[$after]-0.6
    })
    $avg = Measure-PlayerBenchPhase $rows $name
    if ($avg.seconds -lt 4 -or $avg.VideoEncode -le 0) {throw "Insufficient measured time or no encoding during $name."}
    foreach ($r in $rows) {$steady.Add($r)}
    $averages[$name] = $avg
}
$steady | Export-Csv -LiteralPath (Join-Path $folder 'steady.csv')
$baseline = Measure-PlayerBenchPhase @($steady | Where-Object { $_.phase -in 'REPLAY','REPLAY2' }) 'BASELINE'
$delta = foreach ($name in 'PANEL','OVERLAY') {
    $values = [ordered]@{phase=$name}
    foreach ($metric in $fields) { $values[$metric]=[math]::Round($averages[$name].$metric - $baseline.$metric,3) }
    [pscustomobject]$values
}
$table = @($averages.Values) + @($baseline)
$table | Export-Csv -LiteralPath (Join-Path $folder 'averages.csv')
$report = [ordered]@{
    exe_sha256=(Get-FileHash -LiteralPath $exePath).Hash; media_sha256=(Get-FileHash -LiteralPath $mediaPath).Hash
    source_interval_ms=[int]$SourceIntervalMs; pid=$measuredPid; logical_cpu_count=$processors; gpu=$drivers; phase_start_s=$phaseStarts
    method='VOID PID only. Elapsed-time-weighted means. CPU normalized to all logical CPUs. Engine times summed within one type on NVIDIA. Memory in MiB. Omit first 3 s and last 0.6 s of each phase.'
    averages=$table; delta_vs_baseline=$delta
}
$report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $folder 'summary.json') -Encoding utf8
$table | Format-Table -Property (@('phase','seconds') + $fields) -AutoSize | Out-String -Width 180 | Write-Host
Write-Host 'Increase vs replay only, percentage points or MiB'
$delta | Format-Table -AutoSize | Out-String -Width 180 | Write-Host
