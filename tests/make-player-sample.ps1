#requires -Version 7.0
# A local 18 s, 1080p60 H.264 sample. Two AAC tracks carry distinct quiet pulses.
# -VariableRate creates a small CPU-generated VFR sample for VOID_STEP_MEDIA.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutFile,
    [string]$Ffmpeg = 'ffmpeg.exe',
    [switch]$VariableRate
)
$ErrorActionPreference = 'Stop'
$path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutFile)
if ([IO.Path]::GetExtension($path) -ne '.mp4' -or (Test-Path -LiteralPath $path)) {
    throw 'Choose a new .mp4 path.'
}
$arguments = @(
    '-hide_banner','-nostdin','-loglevel','error','-n',
    '-f','lavfi','-i','testsrc2=size=1920x1080:rate=60:duration=18',
    '-f','lavfi','-i','sine=frequency=349:sample_rate=48000:duration=18',
    '-f','lavfi','-i','sine=frequency=698:sample_rate=48000:duration=18',
    '-map','0:v','-map','1:a','-map','2:a',
    '-c:v','h264_nvenc','-preset','p2','-profile:v','high','-g','60',
    '-rc','cbr','-b:v','25M','-pix_fmt','yuv420p',
    '-filter:a',"volume='if(lt(mod(t,0.5),0.14),0.08,0)':eval=frame",
    '-c:a','aac','-b:a','192k','-ac','2','-ar','48000',
    '-movflags','+faststart',$path
)
if ($VariableRate) {
    # Keep frames 0,1,3,4,... to alternate 16.7 and 33.3 ms intervals.
    $arguments = @(
        '-hide_banner','-nostdin','-loglevel','error','-n',
        '-f','lavfi','-i','testsrc2=size=640x360:rate=60:duration=6',
        '-f','lavfi','-i','sine=frequency=250:duration=6',
        '-f','lavfi','-i','sine=frequency=640:duration=6',
        '-map','0:v:0','-map','1:a','-map','2:a',
        '-vf',"select='not(mod(n,3))+eq(mod(n,3),1)'",'-fps_mode','vfr',
        '-c:v','libopenh264','-b:v','2M','-c:a','aac',$path
    )
}
& $Ffmpeg @arguments
if ($LASTEXITCODE) {throw "Cannot generate sample. FFmpeg returned $LASTEXITCODE."}
Write-Output $path

