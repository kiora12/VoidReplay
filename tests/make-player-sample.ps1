#requires -Version 7.0
# A local 18 s, 1080p60 H.264 sample. Two AAC tracks carry distinct quiet pulses.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutFile,
    [string]$Ffmpeg = 'ffmpeg.exe'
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
& $Ffmpeg @arguments
if ($LASTEXITCODE) {throw "Cannot generate sample. FFmpeg returned $LASTEXITCODE."}
Write-Output $path

