#requires -Version 7.0
# .\tests\background.ps1 -Bin .\dist -OutputRoot D:\VoidTests\host-01
# Checks the resident recorder and its disposable UI in a fresh test directory.
[CmdletBinding()]
param(
    [string] $Bin = (Join-Path $PSScriptRoot '..\dist'),
    [string] $OutputRoot = (Join-Path ([IO.Path]::GetTempPath()) ('void-host-' + [guid]::NewGuid().ToString('N')))
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$Bin = (Resolve-Path -LiteralPath $Bin).ProviderPath
$app = Join-Path $Bin 'VoidReplay.exe'
if (-not (Test-Path -LiteralPath $app -PathType Leaf)) { $app = Join-Path $Bin 'void-replay.exe' }
if (-not (Test-Path -LiteralPath $app -PathType Leaf)) { throw "Missing VoidReplay.exe in $Bin" }
$run = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputRoot)
if (Test-Path -LiteralPath $run) { throw "Use a new test directory: $run" }
$run = (New-Item -ItemType Directory -Path $run).FullName
$build = Join-Path $run 'build'
$log = Join-Path $run '.void-host-test\void.log'
Write-Host "Test log: $log"
& (Join-Path $PSScriptRoot 'build-fixture.cmd') $build
if ($LASTEXITCODE -ne 0) { throw "Fixture build failed ($LASTEXITCODE)" }

$fixture = $recorder = $null
$previous = @($env:VOIDREPLAY_BENCH_1080, $env:VOIDREPLAY_BENCH_STEP_MS, $env:VOID_TEST_FILTER)
try {
    $env:VOIDREPLAY_BENCH_1080 = '1'
    $env:VOIDREPLAY_BENCH_STEP_MS = '3'
    $fixture = Start-Process -FilePath (Join-Path $build 'fixture.exe') -ArgumentList '34' `
        -WorkingDirectory $build -WindowStyle Hidden -PassThru
    Start-Sleep -Milliseconds 700
    if ($fixture.HasExited) { throw "Fixture stopped early ($($fixture.ExitCode))" }

    $env:VOID_TEST_FILTER = '1'
    $arguments = '--check-host "{0}" {1}' -f $run, $fixture.Id
    $recorder = Start-Process -FilePath $app -ArgumentList $arguments `
        -WorkingDirectory $Bin -WindowStyle Hidden -PassThru
    if (-not $recorder.WaitForExit(60000)) { throw "Host test timed out. See $log" }
    if ($recorder.ExitCode -ne 0) { throw "Host test failed ($($recorder.ExitCode)). See $log" }
    if (-not (Test-Path -LiteralPath $log -PathType Leaf) -or
        -not (Select-String -LiteralPath $log -Pattern ' HOST PASS$' -Quiet -CaseSensitive)) {
        throw "Missing HOST PASS in $log"
    }
    Write-Host "HOST PASS  $log"
} finally {
    $env:VOIDREPLAY_BENCH_1080, $env:VOIDREPLAY_BENCH_STEP_MS, $env:VOID_TEST_FILTER = $previous
    foreach ($child in @($recorder, $fixture)) {
        if ($null -eq $child) { continue }
        try {
            if (-not $child.HasExited) {
                if ($child -eq $fixture) { [void]$child.CloseMainWindow() }
                if (-not $child.WaitForExit(1500)) {
                    $child.Kill($true)
                    [void]$child.WaitForExit(5000)
                }
            }
        } finally { $child.Dispose() }
    }
}
