#requires -Version 5.1
<#
  Double-click encoder.cmd or run .\tests\encoder.ps1 -Encoder amf [-FullHD].
  Uses the packaged fixture.exe and the portable build in ..\dist or .. .
  No compiler, capture hooks, microphone, system audio, Python or installation.
#>
[CmdletBinding()]
param(
    [ValidateSet('auto','nvenc','amf','qsv','cpu')]
    [string] $Encoder = 'auto',
    [switch] $FullHD,
    [switch] $Interactive,
    [string] $Bin,
    [string] $Fixture
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# Windows PowerShell 5.1 can leave PSScriptRoot empty in param defaults.
$testFolder = [IO.Path]::GetDirectoryName($MyInvocation.MyCommand.Path)
if (!$Fixture) { $Fixture = [IO.Path]::Combine($testFolder, 'fixture.exe') }
if (Test-Path variable:PSNativeCommandUseErrorActionPreference) {
    $PSNativeCommandUseErrorActionPreference = $false
}

if ($Interactive) {
    Write-Host 'VOID  /  Проверка кодировщика'
    Write-Host '1  Авто     2  NVIDIA NVENC     3  AMD AMF     4  Intel QSV     5  CPU'
    do { $answer = Read-Host 'Укажите номер или нажмите Enter для автовыбора' }
    until ($answer -match '^[1-5]?$')
    if ($answer) { $Encoder = @('auto','nvenc','amf','qsv','cpu')[([int]$answer - 1)] }
}
$Encoder = $Encoder.ToLowerInvariant()
$width, $height, $fps, $mode = 1280, 720, 30, 'smoke'
if ($FullHD) { $width, $height, $fps, $mode = 1920, 1080, 60, 'smoke60' }

function Start-EncoderChild([string] $Program, [string] $Arguments, [switch] $Pattern) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Program
    $start.Arguments = $Arguments
    $start.WorkingDirectory = [IO.Path]::GetDirectoryName($Program)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.EnvironmentVariables.Remove('FFREPORT')
    if ($Pattern) {
        # A silent, non-activating moving pattern. It also works without a sound device.
        $start.EnvironmentVariables['VOIDREPLAY_BENCH_1080'] = '1'
        $start.EnvironmentVariables.Remove('VOIDREPLAY_BENCH_SOUND')
        $start.EnvironmentVariables.Remove('VOIDREPLAY_FIXTURE_TRACE')
        $start.EnvironmentVariables.Remove('VOIDREPLAY_BENCH_STEP_MS')
    }
    return [Diagnostics.Process]::Start($start)
}

function Stop-EncoderChild([Diagnostics.Process] $Child, [switch] $Pattern) {
    if ($null -eq $Child) { return }
    try {
        if ($Pattern -and !$Child.HasExited) { [void]$Child.CloseMainWindow() }
        if (!$Child.WaitForExit(5000)) {
            # Only handles returned by Start-EncoderChild, never an existing instance.
            $Child.Kill()
            [void]$Child.WaitForExit(5000)
        }
    } finally { $Child.Dispose() }
}

$run = Join-Path ([IO.Path]::GetTempPath()) ('VoidReplay-encoder-' + [guid]::NewGuid().ToString('N'))
[void](New-Item -ItemType Directory -Path $run)
$reportPath = Join-Path $run 'encoder-report.txt'
$report = [ordered]@{
    result = 'FAIL'
    version = '-'
    requested = $Encoder
    actual = 'none'
    target = '{0}x{1} @ {2}' -f $width, $height, $fps
    source = 'fixture.exe'
    audio = 'off'
    details = 'none'
    ffmpegCode = '-'
    drops = '-'
    seconds = '-'
    frames = '-'
    fps = '-'
    check = 'package'
}

try {
    if (!$Bin) {
        $Bin = [IO.Path]::GetDirectoryName($testFolder)
        $dist = Join-Path $Bin 'dist'
        if (Test-Path -LiteralPath $dist -PathType Container) { $Bin = $dist }
    }
    $Bin = (Resolve-Path -LiteralPath $Bin).ProviderPath
    $app = Join-Path $Bin 'VoidReplay.exe'
    if (!(Test-Path -LiteralPath $app -PathType Leaf)) { $app = Join-Path $Bin 'void-replay.exe' }
    $ffmpeg = Join-Path $Bin 'ffmpeg.exe'
    $ffprobe = Join-Path $Bin 'ffprobe.exe'
    $Fixture = (Resolve-Path -LiteralPath $Fixture).ProviderPath
    if (([IO.Path]::GetFileName($Fixture)) -ne 'fixture.exe') { throw 'fixture' }
    foreach ($file in @($Fixture, $app, $ffmpeg, $ffprobe)) {
        if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw 'package' }
    }
    Write-Host "Проверяю $Encoder, $($report.target). Только тестовое окно, без звука."
    Write-Host 'Не сворачивайте и не закрывайте окно с цветными полосами до окончания проверки.'
    $report.check = 'fixture'
    $pattern = $recorder = $null
    try {
        $pattern = Start-EncoderChild $Fixture '60' -Pattern
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            Start-Sleep -Milliseconds 100
            $pattern.Refresh()
            if ($pattern.HasExited -or $timer.Elapsed.TotalSeconds -gt 10) { throw 'fixture' }
        } until ($pattern.MainWindowHandle -ne [IntPtr]::Zero -and $pattern.MainWindowTitle -eq 'VOID Test Pattern')
        $report.check = 'start'
        $arguments = '--test-fixture "{0}" {1} {2} 0 {3}' -f $run, $pattern.Id, $mode, $Encoder
        $recorder = Start-EncoderChild $app $arguments
        $report.check = 'timeout'
        if (!$recorder.WaitForExit(90000)) { throw 'timeout' }
        $code = $recorder.ExitCode
    } finally {
        try { Stop-EncoderChild $pattern -Pattern }
        finally { Stop-EncoderChild $recorder }
    }
    # Whitelist diagnostics explicitly. No log text, paths, timestamps, account
    # names, machine IDs, hardware inventory or raw exception messages in the report.
    $report.check = 'start'
    foreach ($line in (Get-Content -LiteralPath (Join-Path $run '.void-test\void.log') -Encoding UTF8)) {
        if ($line -match 'Нет подходящего адаптера') { $report.details = 'adapter-missing' }
        elseif ($line -match 'недоступен кодировщик') { $report.details = 'codec-not-packaged' }
        elseif ($line -match 'Не удалось запустить (AMD AMF|NVENC|Quick Sync|программный кодировщик)') { $report.details = 'codec-open' }
        elseif ($line -match 'Нет видеопакетов|потока H.264|передачи кадра') { $report.details = 'encoder-output' }
        elseif ($line -match 'Ошибка.*(D3D11|NV12)|VideoProcessor|CreateTexture2D') { $report.details = 'd3d11' }
        elseif ($line -match 'SPS/PPS|кадры IDR|временные метки H.264') { $report.details = 'bitstream' }
        elseif ($line -match 'Дисплей работает в HDR') { $report.details = 'display-hdr' }
        elseif ($line -match 'Graphics Capture недоступен|StartCapture') { $report.details = 'capture' }
        if ($line -match 'FFmpeg: .*\((-?\d+)\)') { $report.ffmpegCode = $Matches[1] }
        if ($line -match 'TEST started encoder=(nvenc|amf|qsv|cpu)$') {
            $report.actual = $Matches[1]
        }
        if ($line -match 'TEST encoder requested=(auto|nvenc|amf|qsv|cpu) actual=(none|nvenc|amf|qsv|cpu) drops=(\d+) version=([0-9.]+)$') {
            if ($Matches[1] -ne $Encoder) { throw 'request' }
            $report.actual = $Matches[2]
            $report.drops = $Matches[3]
            $report.version = $Matches[4]
        }
    }
    $report.check = 'encoder'
    if ($report.actual -eq 'none' -or ($Encoder -ne 'auto' -and $report.actual -ne $Encoder)) {
        throw 'encoder'
    }
    $report.check = 'replay'
    if ($code -ne 0 -or $report.version -eq '-') { throw 'replay' }
    $files = @(Get-ChildItem -LiteralPath (Join-Path $run 'fixture') -File -Force)
    if ($files.Count -ne 1 -or $files[0].Name -notmatch '^VOID_.*_Clip_\d+\.mp4$') { throw 'clip' }
    $clip = $files[0].FullName
    $report.check = 'mp4'
    $entries = 'format=format_name,duration:stream=codec_type,codec_name,width,height'
    $raw = & $ffprobe -v error -protocol_whitelist file -show_entries $entries -of json $clip 2>$null
    if ($LASTEXITCODE -ne 0) { throw 'probe' }
    $meta = ($raw -join '') | ConvertFrom-Json
    if ($meta.format.format_name -notmatch '(^|,)mp4(,|$)' -or $meta.streams.Count -ne 1) { throw 'mp4' }
    $video = $meta.streams[0]
    if ($video.codec_type -ne 'video' -or $video.codec_name -ne 'h264' -or
        $video.width -ne $width -or $video.height -ne $height) { throw 'video' }
    $culture = [Globalization.CultureInfo]::InvariantCulture
    $seconds = [double]::Parse($meta.format.duration, $culture)
    if (!($seconds -ge 3.0 -and $seconds -le 7.0)) { throw 'duration' }
    $report.seconds = $seconds.ToString('F3', $culture)
    # Decode the entire clip and verify the fixture's white pulse over black.
    # A frozen surface, solid background or corrupt bitstream must fail.
    $report.check = 'decode'
    $filter = 'scale=160:90:flags=area,crop=40:24,signalstats,metadata=mode=print:key=lavfi.signalstats.YAVG:file=-'
    # Keep the original time base. Rounding variable timestamps to nominal
    # FPS creates duplicate DTS in the null muxer even for a valid MP4.
    $samples = & $ffmpeg -v error -xerror -nostdin -threads 2 -protocol_whitelist file -i $clip -map 0:v:0 -vf $filter -fps_mode passthrough -enc_time_base:v demux -f null - 2>$null
    if ($LASTEXITCODE -ne 0) { throw 'decode' }
    $report.check = 'pattern'
    # One signalstats sample per decoded frame, even for fragmented MP4s
    # whose headers have no nb_frames field.
    $report.frames = 0
    $sawDark = $false
    $pulses = 0
    foreach ($line in $samples) {
        if ($line -match '^lavfi\.signalstats\.YAVG=(\d+(?:\.\d+)?)$') {
            $report.frames++
            $y = [double]::Parse($Matches[1], $culture)
            if ($y -lt 70) { $sawDark = $true }
            if ($y -gt 180 -and $sawDark) {
                $sawDark = $false
                $pulses++
            }
        }
    }
    $report.fps = ($report.frames / $seconds).ToString('F1', $culture)
    if ($pulses -lt 2) { throw 'pattern' }
    $report.check = 'h264-mp4-decoded-moving'
    $report.result = 'PASS'
    Write-Host "Проверка пройдена. Работает $($report.actual), в видео $($report.fps) FPS." -ForegroundColor Green
    Write-Host "Тестовый клип  $clip"
} catch {
    Write-Host "Проверка не пройдена. Этап $($report.check)." -ForegroundColor Yellow
    if ($report.check -eq 'encoder') {
        Write-Host 'Выбранный кодировщик не подтверждён. Проверьте драйвер, попробуйте Авто или CPU.'
    } elseif ($report.check -eq 'package') {
        Write-Host 'Распакуйте архив целиком вместе с папкой tests и программой VOID.'
    }
}
$report.GetEnumerator() | ForEach-Object { '{0}={1}' -f $_.Key, $_.Value } |
    Set-Content -LiteralPath $reportPath -Encoding UTF8
if ($Interactive) {
    $name = 'encoder-report-{0}-{1}.txt' -f $Encoder, (Get-Date -Format 'yyyyMMdd-HHmmss')
    $copy = Join-Path $testFolder $name
    try {
        [IO.File]::Copy($reportPath, $copy, $false)
        $reportPath = $copy
    } catch { Write-Host 'В папку tests записать не удалось. Файл остался во временной папке.' }
}
Write-Host 'Для обратной связи достаточно короткого отчёта. VOID ничего не отправляет автоматически.'
Write-Host $reportPath
if ($report.result -ne 'PASS') { exit 1 }
exit 0
